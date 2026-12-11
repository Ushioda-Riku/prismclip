# Microsoft Store 提出用メタデータ（日本語 / ja-JP）

## アプリ名
PrismClip

## 短い説明（Short Description）
超軽量・純ネイティブ Windows 11 Fluent 2 クリップボード履歴＆高速検索・Quick-Look プレビュー HUD

## 詳細な説明（Description）
PrismClip は、Rust + Win32 + Direct2D/DirectWrite でゼロから構築された、Windows 11 Fluent Design 2 準拠の超軽量クリップボード履歴＆変換 HUD です。

常駐メモリわずか数 MB・10ms 未満の瞬時起動で、`Alt + V`（設定で変更可能）を押した瞬間にカーソル位置へ美しく現れ、コピーしたテキスト・画像・ファイルを自在に検索・プレビュー・変換して貼り付けられます。

### 主な特長
- **超高速ハイブリッド検索**: 複数語 AND 検索、`-除外ワード`、`app:chrome`、`type:img`、`is:pinned`、`today` の高度なクエリ構文に対応。全角/半角・大文字/小文字・ひらがな/カタカナ正規化、さらにローマ字（Migemo）検索とカード内ハイライト表示に対応しています。
- **オンデマンド Quick-Look プレビュー**: 画像・PDF・Office 文書・HTML・テキスト・音声/MIDI ファイルを、必要になった瞬間だけ遅延ロードしてプレビュー表示。音声ファイルは自動再生せず 1 クリックで試聴できます。
- **オンデバイス OCR 検索 & 貼付**: Windows 標準の `Windows.Media.Ocr` で画像のテキストをバックグラウンド認識。OCR ヒット時は `[OCR]` バッジと抜粋をカード表示し、1 クリックでテキスト貼り付けが可能です。
- **豊富な出力・変換チップ**: URL クリーンアップ・JSON 整形・パス/引用符付きパス・Base64・PNG Base64・Data URI 出力、検索欄でのインライン計算（`= 12 * 34`）に対応。
- **フルキーボード操作 & スムーズな UI**: `Home`/`End`、`PageUp`/`PageDown`、`Ctrl+1`〜`9` 即貼付、`Ctrl+P` ピン留め、`Del` 削除、`Space` プレビュー、`Tab` タブ切替、ドラッグ対応スクロールバーを完備。
- **完全オフライン・プライバシー重視**: 外部通信ゼロ。パスワード管理アプリは既定で履歴から除外し、API キー等の機密パターンはメモリ限定で 3 分後に自動ゼロクリアされます。

## 新機能（What's New — v0.5.0）
- 高度な検索構文（複数語 AND / `-除外` / `app:` / `type:` / `is:pinned` / `today`）とカード内ハイライト表示を追加
- 画像 OCR ヒット時の `[OCR]` バッジ＋抜粋表示に対応
- 全角/半角・大文字/小文字・半角カナ含む仮名正規化、検索クリアボタン（×）、ヒット件数表示を追加
- フルキーボード操作（`Home`/`End`、`PageUp`/`PageDown`、`Ctrl+1`〜`9`、`Ctrl+P`、`Del`、`Space`、`Tab`）およびスクロールバーのドラッグ＆クリックに対応
- 初回起動ガイドと軽量設定画面（ホットキー変更・スタートアップ登録・除外アプリ・履歴上限・全履歴クリア）を追加
- DPI 変更（`WM_DPICHANGED`）およびシステムテーマ・ハイコントラスト変更（`WM_SETTINGCHANGE`）に完全追従

## 機能ハイライト（Product Features）
- Alt+V で瞬時に起動する Windows 11 Fluent 2 Acrylic HUD
- 複数語 AND・-除外・app:・type:・is:pinned・today 対応の高速検索＆ハイライト
- ローマ字（Migemo）・全半角・仮名正規化検索
- オンデバイス WinRT OCR による画像内テキスト検索＆1クリック貼付
- 画像・PDF・Office・HTML・音声のオンデマンド Quick-Look プレビュー
- パス / 引用符パス / Base64 / Data URI / URL整形 / JSON整形チップ
- フルキーボード操作（Ctrl+1〜9, Ctrl+P, Del, Space, Tab, Home/End, PageUp/Down）
- 完全オフライン・ゼロテレメトリ・パスワード管理アプリ除外・シークレット自動消去

## 検索キーワード（Search Terms — 最大 7 件）
1. クリップボード
2. クリップボード履歴
3. Clipboard Manager
4. OCR
5. 貼り付け
6. ユーティリティ
7. Fluent Design

## カテゴリ / システム要件
- **カテゴリ**: 仕事効率化 (Productivity) / ユーティリティとツール
- **対応 OS**: Windows 10 (19041) 以降 / Windows 11 (x64)
- **プライバシーポリシー**: `docs/PRIVACY_POLICY.md`

## 審査メモ（Certification Notes）
- 本アプリは Win32 デスクトップブリッジ（`runFullTrust`）として動作し、システム全体のクリップボード監視（`AddClipboardFormatListener`）およびグローバルホットキー（`RegisterHotKey`）を使用します。
- `windows.startupTask` は Microsoft Store ポリシーに従い既定で `Enabled="false"` に設定されています。
- ネットワークアクセスは一切行いません。
