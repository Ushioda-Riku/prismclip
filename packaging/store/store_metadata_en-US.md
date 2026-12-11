# Microsoft Store Listing Metadata (English / en-US)

## App Name
PrismClip

## Short Description
Ultra-lightweight native Windows 11 Fluent 2 clipboard history, instant search, OCR, and Quick-Look HUD.

## Full Description
PrismClip is an ultra-lightweight, pure-native Rust + Win32 + Direct2D/DirectWrite clipboard manager crafted specifically for Windows 11 Fluent Design 2.

With a tiny idle memory footprint and sub-10ms summon latency, press `Alt + V` (customizable in Settings) to summon a crisp Acrylic HUD right at your cursor—search, preview, transform, and paste text, images, and files effortlessly.

### Key Highlights
- **Sub-Millisecond Advanced Search**: Supports multi-word AND queries, `-exclude` terms, `app:<name>`, `type:<kind>`, `is:pinned`, and `today`, with fullwidth/halfwidth, case, and Japanese kana/romaji normalization plus in-card match highlighting.
- **On-Demand Quick-Look Preview**: Lazily previews images, PDFs, Office documents, HTML/text files, and audio/MIDI files only when selected or toggled with `Space`. Audio never auto-plays—1-click audition on demand.
- **On-Device OCR Indexing & Paste**: Background text recognition powered by Windows built-in `Windows.Media.Ocr`. OCR matches display an `[OCR]` badge with a highlighted excerpt and a 1-click OCR paste chip.
- **1-Click Format & Transform Chips**: Clean URLs, format JSON, paste file paths, quoted paths, Base64, PNG Base64, or Data URIs, plus inline math evaluation (`= 12 * 34`).
- **Full Keyboard & Pointer Control**: `Home`/`End`, `PageUp`/`PageDown`, `Ctrl+1`–`9` instant paste, `Ctrl+P` pin, `Del` delete, `Space` preview, `Tab` filter cycling, and interactive draggable scrollbar.
- **100% Offline & Privacy-First**: Zero network access and zero telemetry. Password managers are excluded by default, and detected secrets remain RAM-only with automatic 3-minute volatile zeroing.

## What's New (v0.5.0)
- Added advanced search syntax (multi-word AND, `-exclude`, `app:`, `type:`, `is:pinned`, `today`) with in-card match highlights
- Added `[OCR]` badge and matched excerpt display for image OCR search hits
- Added fullwidth/halfwidth/case/kana normalization, search clear button (`×`), and live hit count
- Added full keyboard navigation (`Home`/`End`, `PageUp`/`PageDown`, `Ctrl+1`–`9`, `Ctrl+P`, `Del`, `Space`, `Tab`) and draggable/clickable scrollbar
- Added First-Run Guide and lightweight Settings (hotkey customization, startup toggle, excluded apps, history limit, clear history)
- Added full `WM_DPICHANGED`, `WM_SETTINGCHANGE`, and High Contrast live adaptation

## Product Features
- Instant Alt+V Windows 11 Fluent 2 Acrylic clipboard HUD
- Advanced query syntax (AND, -exclude, app:, type:, is:pinned, today) with highlights
- On-device Windows OCR search with [OCR] badge & 1-click text paste
- On-demand Quick-Look preview for images, PDF, Office, HTML, and audio files
- 1-click Path, Quoted Path, Base64, PNG Base64, Data URI & text transform chips
- Complete keyboard navigation (Ctrl+1–9, Ctrl+P, Del, Space, Tab, Home/End, PageUp/Down)
- 100% offline, zero telemetry, password manager exclusion, and RAM-only secret auto-zeroing

## Search Terms (Max 7)
1. clipboard
2. clipboard manager
3. clipboard history
4. OCR
5. productivity
6. quick look
7. fluent design

## Category & Requirements
- **Category**: Productivity / Utilities & Tools
- **OS**: Windows 10 (19041) or later / Windows 11 (x64)
- **Privacy Policy**: `docs/PRIVACY_POLICY.md`

## Certification Notes
- Packaged as a Win32 Desktop Bridge (`runFullTrust`) app to listen for system clipboard updates (`AddClipboardFormatListener`) and register a user-configurable global hotkey (`RegisterHotKey`).
- `windows.startupTask` is declared with `Enabled="false"` by default per Microsoft Store policy.
- Strictly offline; no network capabilities requested or used.
