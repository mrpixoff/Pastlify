<p align="center">
  <a href="#english">English</a>
  &nbsp;·&nbsp;
  <a href="#русский">Русский</a>
</p>

> **Public Beta · `v0.1.0-beta`** — early release, ad-hoc signed, macOS 13+ (Apple Silicon).
> On first launch, grant **Accessibility** access in System Settings → Privacy & Security → Accessibility.
> If macOS says the developer cannot be verified, run `xattr -cr "/Applications/Pastlify.app"` in Terminal.
>
> **Публичная бета · `v0.1.0-beta`** — ранняя сборка, ad-hoc подпись, macOS 13+ (Apple Silicon).
> При первом запуске выдайте доступ **Универсальному доступу**: Системные настройки → Конфиденциальность и безопасность → Универсальный доступ.
> Если macOS сообщает, что разработчик не проверен, выполните в Terminal: `xattr -cr "/Applications/Pastlify.app"`.

<a name="english"></a>

<p align="center">
  <img src="banner.png" alt="Pastlify — clipboard history at your caret" width="100%">
</p>

<p align="center">
  Lightweight, native macOS clipboard history utility written in Rust. Hold Cmd+V to open a menu right at your text caret — ~11 MB RAM, no Electron.
</p>

<p align="center">
  <a href="../../releases"><img src="https://img.shields.io/badge/v0.1.0--beta-Public%20Beta-FF9F0A?style=flat-square" alt="Public beta v0.1.0-beta"></a>
  <img src="https://img.shields.io/badge/macOS-13%2B-1E1E20?style=flat-square&logo=apple&logoColor=F5F5F7" alt="macOS 13+">
  <img src="https://img.shields.io/badge/Rust-native-1E1E20?style=flat-square&logo=rust&logoColor=0A84FF" alt="Native Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-1E1E20?style=flat-square" alt="MIT license"></a>
</p>

## Why Pastlify?

Most clipboard managers are heavy Electron apps that sit in your Dock and eat memory. Pastlify is a native Rust + AppKit utility (`CGEventTap`, `NSPasteboard`, `NSMenu`) built to stay small, predictable, and out of the way.

![Pastlify caret menu in action](demo-en.png)

- **Short press vs long press:** a short `Cmd+V` (or `Ctrl+V`) behaves like a normal paste; holding past the threshold (default 300 ms, adjustable 150–600 ms) cancels the paste and opens history at the caret.
- **Native menu at the caret:** the position comes from the Accessibility API (`AXFocusedUIElement` → `AXSelectedTextRange` → `AXBoundsForRange`), with a mouse-pointer fallback. Pick with the mouse, `↑`/`↓` + `Enter`, or digits `1`–`9`.
- **Tiny physical footprint:** about **10–11 MB RAM** at rest, measured with `vmmap -summary`. No web engine, no background database, no network code.
- **Pinned snippets and nine quick slots:** pin the current clipboard from the menu-bar item; Pastlify keeps the last 9 unique entries (text, images, files) plus pinned snippets for instant paste with digits `1`–`9`. Older entries are dropped automatically.
- **Rich clipboard support:** copy text, images (`PNG`/`TIFF`) and file references from Finder. Images get lazy thumbnails, and every rich row has a sibling actions submenu: paste the original, run OCR, convert a detected table to CSV/TSV/Markdown/JSON, or copy a relative path, filename, or Base64.
- **Images stay out of JSON:** image bytes live as content-addressed PNGs in `~/Library/Caches/Pastlify/images`, while `history.json` stores only the path. A configurable LRU cache (500 MB by default) is cleaned in the background, but pinned images are never deleted. macOS may purge the cache at any time.
- **OCR and Base64:** OCR uses the native macOS Vision framework and adds the recognized text to history as a new text entry (a Notification Center banner confirms it is ready to paste with `⌘V`). Tip: press **`Ctrl + Cmd + Shift + 4`** to copy a screenshot straight to the clipboard without saving it to the Desktop. Base64 copies are concealed so they are never re-recorded; files above 100 MiB show a memory warning first. Encoding has no artificial size cap.
- **Compact caret menu:** pinned snippets are listed above the nine numbered rows; long titles are truncated to 36 characters, newlines are shown as `↵`, and full text stays in the tooltip. Action rows sit below their entry and never take a digit.
- **Privacy by default:** passwords, concealed, transient, auto-generated, 1Password and Bitwarden clipboard types never pollute history. Plain-text behaviour and the existing privacy filter are unchanged for rich media.
- **Live settings:** the settings window runs as a short-lived separate process. Accessibility status refreshes once a second; the orange `Grant Access` button turns green `Active` without a restart.
- **Live localization:** switch between English and Russian and press `Save & Close` — both the status-bar menu and the caret menu update immediately, including the empty-history placeholder.
- **Native Launch at Login:** backed by a macOS LaunchAgent and kept in sync with the real system state.
- **Keyboard safety:** the `CGEventTap` re-enables itself after `kCGEventTapDisabledByTimeout`, and a watchdog prevents a stuck modifier key.
- **Durable local storage:** settings and history are written atomically (temp file + `fsync` + `rename`).

<p align="center">
  <img src="screenshot-en.png" alt="Pastlify settings window in English" width="420">
</p>

## Installation

1. Go to the [Releases](../../releases) page and download `Pastlify-v0.1.0-beta-macOS.dmg`.
2. Open the disk image and drag **Pastlify.app** into your `/Applications` folder.
3. Launch the app. macOS will ask for **Accessibility** access — click **Allow**. If the permission dialog does not appear, open System Settings → Privacy & Security → Accessibility and enable Pastlify there. No relaunch is needed: the hotkey checks permission every 1.5 s and starts by itself.
4. If the hotkey still does not fire, also check **Input Monitoring**. Optionally enable **Launch at Login** in Settings or from the menu-bar icon.

> Since the app is ad-hoc signed and not notarized, macOS may say the developer cannot be verified. Right-click the app in Applications and select **Open**, or run `xattr -cr "/Applications/Pastlify.app"` in Terminal.

## Building from Source

Requires macOS 13+, the Rust toolchain (`cargo`) and Xcode Command Line Tools:

```bash
git clone https://github.com/mrpixoff/Pastlify.git
cd Pastlify
cargo test
./build_app.sh
```

This compiles the release binary, generates the application bundle with `LSUIElement` enabled (menu bar only, no Dock icon), ad-hoc signs it, clears stale Accessibility entries and installs it to `/Applications/Pastlify.app`. Repository artwork can be regenerated with `python3 scripts/make_assets.py`.

## Data & Configuration

All settings and clipboard history are stored locally in standard macOS application support paths:

- Settings: `~/Library/Application Support/Pastlify/settings.json`
- History: `~/Library/Application Support/Pastlify/history.json`
- Image cache: `~/Library/Caches/Pastlify/images/` (500 MB LRU by default, adjustable 50–10240 MB)
- LaunchAgent: `~/Library/LaunchAgents/com.mrpixoff.pastlify.plist` (only when Launch at Login is enabled)

Writes are atomic and there are no network requests. Passwords and transient clipboard entries are not persisted. Image files are referenced by absolute `file://` URL, so files moved or deleted after copying are reported as missing. The image cache is disposable: macOS may purge it, and cleanup never removes pinned images.

## License

MIT

---

<a name="русский"></a>

<p align="center">
  <img src="banner-ru.png" alt="Pastlify — история буфера у каретки" width="100%">
</p>

<p align="center">
  Лёгкая нативная утилита для macOS на Rust: зажмите Cmd+V — и история буфера откроется прямо у текстовой каретки. ~11 МБ ОЗУ, без Electron.
</p>

## Почему Pastlify?

Большинство менеджеров буфера — тяжёлые Electron-приложения, которые висят в Dock и съедают сотни мегабайт памяти. Pastlify — нативное приложение на Rust + AppKit (`CGEventTap`, `NSPasteboard`, `NSMenu`), которое остаётся лёгким и незаметным.

![Меню Pastlify у текстового курсора](demo-ru.png)

- **Короткое и долгое нажатие:** короткое `Cmd+V` (или `Ctrl+V`) работает как обычная вставка; удержание дольше порога (по умолчанию 300 мс, настраивается 150–600 мс) отменяет вставку и открывает историю у каретки.
- **Нативное меню у каретки:** позиция берётся через Accessibility API (`AXFocusedUIElement` → `AXSelectedTextRange` → `AXBoundsForRange`), с резервным открытием у указателя мыши. Выбор мышью, `↑`/`↓` + `Enter` или цифрами `1`–`9`.
- **Маленький физический профиль:** около **10–11 МБ ОЗУ** в покое (замер `vmmap -summary`). Никакого веб-движка, фоновой базы данных и сетевого кода.
- **Закреплённые сниппеты и девять быстрых слотов:** текущий буфер можно закрепить из меню иконки; Pastlify хранит последние 9 уникальных записей (текст, изображения, файлы) плюс закреплённые сниппеты для мгновенной вставки цифрами `1`–`9`. Более старые записи удаляются автоматически.
- **Поддержка rich media:** копируйте текст, изображения (`PNG`/`TIFF`) и ссылки на файлы из Finder. У изображений есть ленивые миниатюры, а у каждой rich-строки — соседнее подменю действий: вставить оригинал, распознать текст (OCR), преобразовать найденную таблицу в CSV/TSV/Markdown/JSON либо скопировать относительный путь, имя файла или Base64.
- **Изображения не попадают в JSON:** байты лежат в content-addressed PNG в `~/Library/Caches/Pastlify/images`, а `history.json` хранит только путь. LRU-кэш (по умолчанию 500 МБ) чистится в фоне, но закреплённые изображения не удаляются. macOS может очистить кэш в любой момент.
- **OCR и Base64:** OCR использует нативный фреймворк macOS Vision и добавляет распознанный текст в историю новой текстовой записью (уведомление macOS подтверждает, что текст готов ко вставке через `⌘V`). Подсказка: нажмите **`Ctrl + Cmd + Shift + 4`**, чтобы скриншот сразу попал в буфер обмена, не сохраняясь на Рабочий стол. Base64 копируется как concealed-текст и не записывается повторно; для файлов больше 100 МиБ сначала показывается предупреждение о памяти. Искусственного ограничения размера кодирования нет.
- **Компактное меню у каретки:** закреплённые сниппеты перечислены выше девяти пронумерованных строк; длинные заголовки обрезаются до 36 символов, переносы строк показываются как `↵`, полный текст остаётся в tooltip. Строки действий идут под своей записью и не занимают цифры.
- **Приватность по умолчанию:** пароли, concealed-, transient-, auto-generated-записи, а также типы 1Password и Bitwarden никогда не засоряют историю. Поведение обычного текста и существующий privacy-фильтр для rich media не меняются.
- **Живые настройки:** окно настроек работает в отдельном короткоживущем процессе. Статус Accessibility обновляется раз в секунду: оранжевая кнопка `Дать доступ` сама становится зелёной `Активно`.
- **Живая локализация:** переключатель EN/RU и кнопка `Сохранить и закрыть` сразу меняют меню иконки и меню у каретки, включая пункт `История пуста`.
- **Нативный автозапуск:** через LaunchAgent macOS, состояние синхронизируется с системой.
- **Защита клавиатуры:** `CGEventTap` сам включается после `kCGEventTapDisabledByTimeout`, а watchdog не даёт модификатору «залипнуть».
- **Надёжное хранение:** настройки и история записываются атомарно (временный файл + `fsync` + `rename`).

<p align="center">
  <img src="screenshot-ru.png" alt="Окно настроек Pastlify на русском" width="420">
</p>

## Установка

1. Откройте страницу [Releases](../../releases) и скачайте `Pastlify-v0.1.0-beta-macOS.dmg`.
2. Откройте образ диска и перетащите **Pastlify.app** в папку `/Applications`.
3. Запустите приложение. macOS попросит доступ **Универсальный доступ** — нажмите **Разрешить**. Если диалог не появился, откройте Системные настройки → Конфиденциальность и безопасность → Универсальный доступ и включите Pastlify. Перезапуск не нужен: хоткей проверяет разрешение каждые 1.5 с и включается сам.
4. Если хоткей всё равно не срабатывает, проверьте также **Мониторинг ввода**. При желании включите **«Запускать при входе в систему»** в настройках или через меню иконки.

> Приложение подписано ad-hoc и не нотаризовано, поэтому macOS может сообщить, что разработчик не проверен. Нажмите правой кнопкой на приложение в Applications и выберите **Открыть**, либо выполните в Terminal: `xattr -cr "/Applications/Pastlify.app"`.

## Сборка из исходников

Нужны macOS 13+, Rust toolchain (`cargo`) и Xcode Command Line Tools:

```bash
git clone https://github.com/mrpixoff/Pastlify.git
cd Pastlify
cargo test
./build_app.sh
```

Скрипт собирает release-бинарник, создаёт `.app`-бандл с `LSUIElement` (только меню-бар, без Dock), подписывает его ad-hoc, сбрасывает устаревшие записи Accessibility и устанавливает готовое приложение в `/Applications/Pastlify.app`. Ассеты репозитория можно пересоздать командой `python3 scripts/make_assets.py`.

## Данные и конфигурация

Все настройки и история буфера хранятся локально в стандартных папках macOS:

- Настройки: `~/Library/Application Support/Pastlify/settings.json`
- История: `~/Library/Application Support/Pastlify/history.json`
- Кэш изображений: `~/Library/Caches/Pastlify/images/` (LRU на 500 МБ по умолчанию, настраивается 50–10240 МБ)
- LaunchAgent: `~/Library/LaunchAgents/com.mrpixoff.pastlify.plist` (только при включённом автозапуске)

Запись атомарная, сетевых запросов нет. Пароли и transient-записи не сохраняются. Файлы хранятся как абсолютные `file://`-ссылки, поэтому перемещённый или удалённый файл помечается как отсутствующий. Кэш изображений одноразовый: macOS может его очистить, а фоновый cleanup никогда не удаляет закреплённые изображения.

## Лицензия

MIT
