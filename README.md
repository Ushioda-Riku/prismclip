# prismclip

Rust と Win32 / Direct2D / WinRT OCR で書いた Windows 11 向けのネイティブクリップボード履歴・変換 HUD です。
`Alt+V` (または設定で `Win+V` 置換) の単一トリガーから履歴検索・整形・OCR をまとめて呼べるように作りました。必要な人の助けになれば幸いです。

## コンセプト

- 単一バイナリ (~1 MB) の純ネイティブ実装 (Win32 + Direct2D + DirectWrite + DWM Acrylic)
- クリップボード履歴を時間層 (`NOW`, `RECENT`, `TODAY`, `THIS WEEK`, `ARCHIVE`)、連続編集チェーン、同一アプリの連続コピーで自動グルーピング
- フォーカス中のカードに文脈に応じた変換アクション (`Clean URL`, `Markdown`, `Pretty JSON`, `WSL Path`, `OCR` 等) を表示
- Windows 標準の `Windows.Media.Ocr` による画面 OCR、ローマ字検索、ファイル保存・開くダイアログ時のエクスプローラータブ移動補助
- WAL 形式の履歴保存と機密データ対策のゼロクリア処理

## ビルドとテスト

```powershell
cargo test
cargo build --release
.\target\release\prismclip.exe
```
