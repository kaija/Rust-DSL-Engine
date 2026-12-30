# Changelog

格式依照 [Keep a Changelog](https://keepachangelog.com/zh-TW/1.1.0/)，版本依照 [Semantic Versioning](https://semver.org/lang/zh-TW/)。

## [Unreleased]

第一版（0.1.0）。

### Added

- 規則格式：`id`、`description`、`tags`、`message`、`group_by`、`let`、`when`、`emit`、`evidence`，可由任何 serde 格式讀取。
- 運算式語言：在編譯規則時檢查語法、欄位、型別與函數，一次列出全部錯誤，附位置與修正建議（E001–E015）。
- 集合方法 15 個，字串、時間、數學、轉型與分級函數；完整清單見 [docs/LANGUAGE.md](docs/LANGUAGE.md)。
- `Engine`：對一批同型別的 message 求值；單一規則的執行期錯誤不影響其他規則。
- `Engine::reload`、`Engine::reload_with`：執行中替換規則或 schema，編譯失敗時維持原本的版本。
- `Engine::explain`：列出一條規則的每個運算式算出什麼。
- `Function` 與 `Aggregate`：以 trait 擴充函數。
- `Record`：抽象資料來源；預設的 `prost-reflect` feature 提供 `DynamicMessage` 的實作。
- `Limits`：運算式長度、巢狀深度、求值步數與字串長度的上限。
