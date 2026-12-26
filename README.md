# TFGosu Renderer v2 (Скины · Автоплей · Реплеи)

Единая утилита для `osu!standard` с общим TUI и полным CLI на базе GPU (`wgpu` 4x MSAA + 2x SSAA) и FFmpeg (`NVENC`, `QSV`, `AMF`, `libx264`). Объединяет превью скинов, автоплей карт с выбором модов и рендер реплеев `.osr` / профилей игроков osu!.

Запустите `tfgosu-renderer.exe` или перетащите на него архив `.osk`, папку скина либо файл реплея `.osr`. Для видео потребуется FFmpeg в `PATH` и GPU с поддержкой Vulkan или DirectX 12.

## Возможности v2

- **Точный рендер модов osu!lazer (`HD`, `HR`, `DT`, `NC`)**:
  - **Hidden (`HD`)**: исчезновение кругов, тел/голов/тиков/хвостов слайдеров (`Easing.Out`) и спиннеров, показ approach circle только на первом объекте (кроме спиннера), ранги `SH`/`XH`.
  - **Hard Rock (`HR`)**: вертикальное отражение поля и кривых слайдеров (`384 - y`), масштабирование `AR/OD/HP × 1.4` и `CS × 1.3` (до 10), пересчёт стекинга и follow points после отражения.
  - **Double Time (`DT`)**: скорость `1.5x` (и кастомный `speed_change` из `.osr`), сохранение тональности по умолчанию (`AdjustPitch`), конвертированный Unstable Rate (`UR / clock_rate`), синхронизация видео карты и аудио.
  - **Nightcore (`NC`)**: сдвиг тональности `1.5x` + ритмическая дорожка (`nightcore-kick/clap/hat/finish`) с точным соблюдением `OmitFirstBarLine` и тактовых размеров 3/4 и 4/4.
  - Отображение значков активных модов в игровом HUD и на End Screen (из скина `selection-mod-*` или встроенных бейджей в стиле osu!lazer).
- **Превью скинов (7 PNG · 3840×2160)** — круги, трейл, слайдеры, обратная стрелка, оценки 300/100/50/miss, спиннер, зигзаг, экран итогов. Встроены **Classic** и **Argon**.
- **Автоплей карт (MP4)** — поиск по `osu.direct` + локальным библиотекам (`Songs`, `osu!lazer`, `.osz`) с автоматическим скачиванием `.osu`, песни и фона (плюс fallback на `.osz` без видео) и поддержкой модов `HD`/`HR`/`DT`/`NC`.
- **Реплеи `.osr` и профили osu! (MP4 / PNG)** — локальные `.osr`, поиск скоров игрока по нику, скачивание через OAuth2 или через браузер (`B`), автопоиск карты по MD5 на зеркалах, расчёт живого и финального PP (`rosu-pp`).
- **Полная настройка качества и визуала (автосохранение в `app_config.json`)** — разрешение (`144p`..`4K` / `WxH`), FPS (`1..480`), SSAA (`1x`/`2x`), H.264 энкодер (`Auto`/`NVENC`/`QSV`/`AMF`/`libx264`), `CQ/CRF` (`0..51`), затемнение фона, размер курсора, громкость музыки/хитсаундов, End Screen и все 10 переключателей HUD/эффектов.

## Командная строка

```powershell
# TUI
.\tfgosu-renderer.exe --songs "D:\Osu!Stable\Songs"

# Превью скина (7 PNG 4K) или одиночный кадр реплея
.\tfgosu-renderer.exe preview --skin classic --output "D:\Previews"
.\tfgosu-renderer.exe preview play.osr --resolution 1080p --progress 0.35 -o frame.png
.\tfgosu-renderer.exe preview play.osr --end-screen-frame -o endscreen.png

# Поиск карт и автоплей с модами и настройками качества
.\tfgosu-renderer.exe search "freedom dive"
.\tfgosu-renderer.exe video 2222070 --mods HDHRNC --resolution 1440p --fps 120 --ssaa 2 --cq 14

# Рендер реплея .osr или скора игрока osu!
.\tfgosu-renderer.exe replay play.osr --skin classic --resolution 1080p --fps 60 --ssaa 2 -o replay.mp4
.\tfgosu-renderer.exe lookup --user ttfotg --category best
.\tfgosu-renderer.exe replay --user ttfotg --best 1 --browser-download -o top1.mp4

# Служебные команды
.\tfgosu-renderer.exe inspect play.osr
.\tfgosu-renderer.exe skin-info classic
.\tfgosu-renderer.exe skins
.\tfgosu-renderer.exe encoders
.\tfgosu-renderer.exe oauth --client-id <ID> --client-secret <SECRET>
.\tfgosu-renderer.exe default-config
```

## Сборка

```powershell
cargo build --release
cargo test --release --workspace
cargo clippy --release -p tfgosu-tui --no-deps --all-targets -- -D warnings
```
