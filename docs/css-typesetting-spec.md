---
title: Pure Rust CSS Paged Media 組版サブセット仕様
description: ブラウザ非依存の Pure Rust CSS 組版エンジン向け対応 CSS サブセット、非目標、soraneDocs Markdown タグ互換マトリクス、Conformance 検証契約、および crates/sorane-typeset v1.0 / v1.1 実装ステータス（PDF 規格検証・表組・MathML 2D・縦書き JLREQ・BiDi・Variable Fonts・WASM・CLI）。
lang: ja
section: Reference
---

# Pure Rust CSS Paged Media 組版サブセット仕様

[README](../README.md) · [Syntax Quick Reference (`sorane-dev/mark`)](https://github.com/sorane-dev/mark/blob/main/docs/syntax-reference.md) · [Editions, Publication Markup, and References (`sorane-dev/mark`)](https://github.com/sorane-dev/mark/blob/main/docs/editions-and-publication.md)

本ドキュメントは、ブラウザ（Chromium 等）に依存せず Pure Rust で Vivliostyle 相当の書籍・技術書・公文書組版を実現するための **組版用 CSS Paged Media サブセット仕様（Normative Contract）** である。Phase 0 で策定した契約を基に、`crates/sorane-typeset` v1.0.0 および v1.1 品質強化（PDF 規格自動検証・表組拡充・縦書き `lang`/傍注・JLREQ 深化）まで実装済みである。対象を汎用 Web CSS ではなく組版用サブセットに限定し、Markdown タグレベルでは `soraneDocs`（`sorane-dev/docs`）との互換性を目標に定める。

共通の改正原稿からの五点セット生成、縦書き段組、字詰め、禁則、新旧対照表の指定方法と制限は[組版見本](../examples/legislation/README.md)を参照。

## 目的と設計原則

### 位置付けとライセンス方針

- **MIT / Apache-2.0 統一**: `sorane-mark`・`sorane-dev/sites`・`sorane-dev/font`・`sorane-dev/moji` と同じパーミッシブライセンスの下で、CLI / ライブラリ / WASM へ自由に組み込める組版基盤を目指す。
- **`ibisOffice`（`sorane-dev/docs`）との棲み分け**: `ibisOffice` は `AGPL-3.0-only`（商用デュアル）であり「Microsoft Word と画素レベルで互換な編集体験・行政提出用 `.docx` 流通」を最適化する器である。一方、本仕様の組版エンジンは「Word 互換制約から自由な出版組版品質（JLREQ・CSS Paged Media）」「Web / PDF ワンソース生成」「ヘッドレスかつ決定論的なバッチ組版」を担う。

### 5 つの設計柱

1. **論理座標系ファースト（Logical Coordinates First）**: レイアウト計算全体を物理軸（`x`/`y`, `width`/`height`）ではなく論理軸（`inline-size`/`block-size`, `inline-start`/`inline-end`, `block-start`/`block-end`）で記述し、描画直前に `writing-mode` へ射影する。
2. **Fragmentation-First**: 単一の長いキャンバスを描いてからスライスするのではなく、残りブロックサイズ・ページテンプレート・脚注領域を制約として渡し、Box Tree から直接 Fragment Tree を生成する。
3. **多パス収束（Multi-pass Convergence）**: `counter(pages)`・`target-counter()`・`leader()`・`float: footnote`（特に `footnote-policy: line`）の循環依存を、上限回数と発散検知を備えた反復収束ループで解く。
4. **バイト単位決定論（Byte-identical Determinism）**: 同一の入力文書・CSS・フォント・アセットから、実行環境を問わずバイト単位で同一の HTML/IR/PDF を生成する。
5. **`soraneDocs` Markdown タグ互換**: 同じ Markdown 原稿を `soraneDocs`（編集・DOCX）と `sorane-mark`（自動組版・CSS Paged Media / WebPub）で相互運用できるよう、フロントマター・ディレクティブ・インライン記法の互換契約を明文化し自動検証する。

### 想定パイプライン

```text
sorane-mark (Markdown -> HTML / CSS / Metadata IR)
  -> [1] Parse & Cascade (html5ever + cssparser + 自前 CSS セレクタ / SelectorIndex / Paged Media パーサ)
  -> [2] Logical Box Tree (全プロパティを inline / block 論理軸へ正規化)
  -> [3] Text & Inline Engine (skrifa + harfrust + icu_segmenter + wuff + 自前 UAX #9 BiDi / Liang ハイフネーション / Knuth-Plass)
         - 横書き・縦書きともに自前インラインフォーマッタ（横書き: 2段ルビ・BiDi・光学マージン・Knuth-Plass、縦書き: UAX #50 分割・vert/ruby GSUB・Format 14 IVS・JLREQ）
  -> [4] Fragmentation & Multi-pass Page Engine (自前実装 + taffy Flex/Grid サブレイアウト)
  -> [5] Vector / PDF Backend (krilla + krilla-svg -> PDF / PDF/A-2b / PDF/A-4 / PDF/X-4 / PDF/UA-1)
```

※ Flexbox / Grid は `taffy` へサブレイアウト委譲し、長大なコンテナはページ・段をまたぐ行バンド改ページに対応する（`break-inside: avoid` 指定時は一体保持）。

## CSS 組版サブセット仕様（Normative Contract）

### 対応 At-rules

| At-rule | 主な対象構文 | 導入 Phase |
| --- | --- | --- |
| `@media` | `@media print`, `@media all`（`prefers-color-scheme` は印刷時 `light` 固定） | Phase 1 |
| `@layer` | `@layer sorane-base { ... }` 等のカスケード層 | Phase 1 |
| `@page` | 無名 `@page`, `:first`, `:left`, `:right`, `:blank`, 名前付き（`landscape`, `portrait`, `wide`, `cover`, `colophon`, 任意名） | Phase 1–2 |
| マージンボックス | `@top-left-corner`, `@top-left`, `@top-center`, `@top-right`, `@top-right-corner`, `@right-top`, `@right-middle`, `@right-bottom`, `@bottom-right-corner`, `@bottom-right`, `@bottom-center`, `@bottom-left`, `@bottom-left-corner`, `@left-bottom`, `@left-middle`, `@left-top` | Phase 2 |
| `@footnote` | 脚注領域の境界線・余白・配置制御 | Phase 3 |
| `@font-face` | 埋め込み／ローカルフォント（TTF / OTF / TTC / WOFF / WOFF2）と `font-family` / `font-weight` / `font-style` / `unicode-range` | Phase 2 |
| `@counter-style` | CSS Counter Styles Level 3（`cyclic`/`fixed`/`symbolic`/`alphabetic`/`numeric`/`additive`/`extends`, `range`/`pad`/`negative`/`prefix`/`suffix`/`fallback`, `hiragana`/`katakana`/`hiragana-iroha`/`katakana-iroha` 等の日本語組込み表記） | Phase 4–5（実装済） |

### 対応セレクタとカスケード

- **基本・結合子**: 型、クラス、ID、`*`、子孫（空白）、子（`>`）、隣接（`+`）、一般兄弟（`~`）。
- **属性セレクタ**: `[attr]`, `[attr="val"]`, `[attr^="prefix"]`, `[attr$="suffix"]`, `[attr*="substr"]`（例: `a[href^="http"]`, `nav[role="doc-toc"]`）。
- **関数・構造擬似クラス**: `:not(...)`, `:is(...)`, `:where(...)`, `:first-child`, `:last-child`, `:nth-child(...)`, `:root`, `:first-of-type`。
- **擬似要素**: `::before`, `::after`, `::marker`, `::footnote-call`, `::footnote-marker`。
- **値機構**: CSS Custom Properties（`--*` と `var()`）、`calc()`、`min()`、`max()`、`attr()`、`!important`、`@layer` 優先順位。

### 対応プロパティ一覧

#### ボックス・サイズ・テーブル・局所レイアウト（Phase 1–3 / v1.1）

- `display`（`block`, `inline`, `inline-block`, `list-item`, `table`, `table-caption`, `table-column-group`, `table-column`, `table-header-group`, `table-row-group`, `table-footer-group`, `table-row`, `table-cell`, `flex`, `grid`, `none`）
- 論理・物理ボックス寸法: `margin*`, `padding*`, `border*`, `inline-size`, `block-size`, `width`, `height`, `min-inline-size`, `max-inline-size`, `min-block-size`, `max-block-size`, `min-width`, `max-width`, `min-height`, `max-height`, `box-sizing`, `border-radius`
- テーブル: `border-collapse`（`collapse`, `separate`）, `border-spacing`, `table-layout`（`auto`, `fixed`）, `vertical-align`（`top`, `middle`, `bottom`）, `caption-side`（`top`, `bottom`, `block-start`, `block-end`）、`<colgroup>`/`<col>` および単一列セル幅ヒント、複数ページでの `<tfoot>` 繰り返し（非最終ページの複製を PDF/UA-1 `Artifact` 化）、縦書き内水平アイランド表への共通適用、PDF/UA-1 `Caption`（`Table` 先頭子要素配置）および `THead` / `TBody` / `TFoot` 構造化タグ
- 非分割・行バンド分割サブコンテナ向け Flex / Grid: `flex`, `flex-direction`, `flex-wrap`, `grid-template-columns`, `grid-template-rows`, `grid-column`, `grid-row`, `gap`, `column-gap`, `row-gap`, `align-items`, `align-self`, `justify-content`, `justify-items`, `place-items`
- 位置決め（局所要素向け）: `position`（`static`, `relative`, `absolute`, `running()`）, `inset*`, `top`, `right`, `bottom`, `left`, `z-index`, `overflow`（`visible`, `hidden`, `clip`）

#### Fragmentation・Paged Media・GCPM（Phase 2–5 / v1.2）

- ページ制御: `page`, `size`（`A4`, `A5`, `B5`, `JIS-B5`, `JIS-B4`, `letter`, `landscape`, `portrait`, 任意長さ）, `bleed`, `marks`（Phase 5）
- 分割制御: `break-before`, `break-after`, `break-inside`（および `page-break-before`, `page-break-after`, `page-break-inside` 互換エイリアス）, `orphans`, `widows`, `box-decoration-break`
  - 通常フローのブロックに `break-inside: avoid` が指定され、現在の段・ページで分割が生じる場合は次の段・ページで一体配置を試す。そこでも分割が必要なときは元の位置から組み直し、子要素の分割回避と強制改ページを適用する。
  - 横書きの単段で、見出しの `break-after: avoid` と直後のブロックの `break-inside: avoid` が競合し、見出しだけがページ末に残る場合、見出しから次ページで再配置する。ページ先頭でも収まらない表・コード（キャプション付きも含む）は行単位の分割を許す。表のヘッダーと先頭行のまとまり、明示的な改ページを維持する。
- 生成コンテンツ・カウンタ・しおり: `content`（文字列, `attr()`, `string()`, `counter()`, `counters()`, `target-counter()` [任意カウンタ対応・マルチパス収束], `target-counters()` [ネストカウンタ・マルチパス収束], `target-text()` [`content`/`before`/`after`/`first-letter`・マルチパス収束], `leader()` [横・縦両対応・上限4096], `element()`, `open-quote`/`close-quote`）, `string-set`, `counter-reset`, `counter-set`, `counter-increment`, `@counter-style`（`list-style-type` / `@page` マージンボックス連動）, `quotes`（`<q>` 入れ子・`lang` 既定引用符対応）, `bookmark-level`（`none` 除外・任意要素昇格）, `bookmark-label`（`content()`/`attr()`/文字列連結）, `bookmark-state`（`open`/`closed`）
- HTML5 非表示・内蔵目次: UA スタイルシート `[hidden] { display: none; }`（author CSS 上書き可・採番/しおり/TOC 自動除外）、`<nav role="doc-toc" data-toc-auto [data-toc-depth="N"] [data-toc-leader="..."]>`（`<ul>`/`<ol>` 非包含時のみ多パス収束で自動展開）
- 脚注・傍注・索引（Phase 3 / v0.6 / v0.8 / v1.1 / v1.2）: `float: footnote` / `float: footnote(<stream>)`（複数独立脚注ストリーム、`data-footnote-stream` / `--sorane-footnote-stream`、独立採番とページ下部グループ表示）/ `float: sidenote`（横組外余白配置・縦組天マージン頭注配置・衝突回避・狭余白時下部脚注フォールバック・縦書きインラインフローからの抽出対応）, `footnote-display`（`block`, `inline`, `compact`・横並びパッキング対応）, `footnote-policy`（`auto`, `line`）, 巻末索引生成（`data-index` / `data-index-sub` / `data-index-sort`, `role="doc-index"` / `data-index-target` / `.sorane-index`, 重複排除・ページ範囲圧縮・クリック可能リンク・マルチパス収束）
- ページフロート（Phase 5）: `float`（`top`, `bottom`, `block-start`, `block-end`, `inline-start`, `inline-end`, `snap-block`, `left`, `right`, `none`）, `clear`

#### タイポグラフィ・日本語組版・縦書き・BiDi（Phase 2, 4, v0.5–v1.3）

- 基本文字組・Variable Fonts・BiDi・行グリッド・エディトリアル擬似要素: `font`, `font-family`, `font-size`, `font-weight`（連続可変軸対応）, `font-style`, `font-variant*`, `font-feature-settings`, `font-variation-settings`, `font-optical-sizing`（`auto`, `none`・`opsz`/`wght` 自動マップ）, `direction`（`ltr`, `rtl`）, `unicode-bidi`（`normal`, `embed`, `isolate`, `bidi-override`, `isolate-override`, `plaintext`・Pure Rust UAX #9 実装・括弧鏡像反転・L2 視覚並べ替え）, `line-height`, `line-grid`（`match-parent`, `create`）, `line-snap`（`none`, `baseline`, `contain`・`--sorane-baseline-grid` 連動）, `letter-spacing`, `word-spacing`, `text-align`, `text-align-last`, `text-indent`, `text-decoration*`（`text-decoration-style`: `solid`/`double`/`dotted`/`dashed`/`wavy`, `text-decoration-color`, `text-decoration-thickness`, `text-underline-offset`）, `text-underline-position`（`auto`/`under`/`left`/`right`・縦組左右傍線切替）, `text-shadow`（`Artifact` タグ付き決定的ベクタ影）, `text-transform`（`uppercase`, `lowercase`, `capitalize`, `full-width`）, `text-wrap`（`wrap`, `pretty`, `balance`, `nowrap`）, `text-spacing-trim`, `text-autospace`, `vertical-align`, `white-space`（`pre-line` 等）, `word-break`, `overflow-wrap`, `hyphens`（`none`, `manual`, `auto`・Pure Rust Liang `hyphenation` feature 分離）, `margin-trim`（`block` / `block-start`・ページ/段頭行取り先行余白抑止）, `::first-letter`（`float: left` 複数行ドロップキャップ L 字回り込み・インライン大初字）, `::first-line`（先頭行専用スタイル・大文字化・色・トラッキング）
  - 欧文の自動両端揃えでは、単語間の空白1個あたりに 0.5em を超える追加幅が必要な行を自然幅で配置する。明示的な `text-align-last: justify` の最終行と、和欧混植の文字間調整は従来どおり扱う。
- 縦書き・横書き日本語組版（Phase 4 / v0.6 / v1.1 / v1.2 / v1.5）: `writing-mode`（`horizontal-tb`, `vertical-rl`, `vertical-lr` 実レイアウト対応・`@page` マージンボックス縦組小口柱/ノンブル対応）, `text-orientation`（`mixed`, `upright`, `sideways`・`@page` マージンボックス対応・OpenType `BASE`/`OS/2` 基準の横転欧文中央ベースライン補正 §3.2.1）, `text-combine-upright`（`all`, `none`, `digits` 既定2桁・上限指定2〜4桁・`@page` マージンボックス対応）, `text-emphasis`（`-webkit-text-emphasis` 互換エイリアス含む・縦組/横組両対応・JLREQ §3.3.9 句読点/括弧圏点除外・ルビ対向側自動退避）, `text-emphasis-position`（`over`/`under`・`right`/`left`）, `text-emphasis-color`, `line-break`（`strict`, `normal`, `loose`, `anywhere`・`cl-09`/`cl-10`/`cl-11` 厳密差別化）, `hanging-punctuation`（横組光学マージン補正・縦組ぶら下げ・複合指定 `first allow-end` 等）, 縦書き run 単位の `lang` 伝播（PDF/UA-1 `/Lang`）, 縦書き `float: sidenote` 天マージン頭注配置（X 軸衝突回避・狭余白フォールバック）および縦組脚注合印（JLREQ §4.2.5・1〜3文字ラベルの正立肩付き縦中横描画）, JLREQ 行組版コア（結合濁点・半濁点 `U+3099`/`U+309A` クラスタ保護、`cl-01`–`cl-26` 拡張文字クラス分類、ノノカギ `U+301D`–`U+301F`・二の字点 `U+303B`・くの字点 `U+3033`/`U+3034`+`U+3035`・前置/後置記号/単位記号 `¥100`/`20℃`/`5㎡` 分離禁止、句読点＋中点 `-0.5em` 詰め、JLREQ §3.1.7 区切り約物 `！？` 後全角/半角アキ、§3.8.2–§3.8.3 追い込み優先の行内約物アキ圧縮、§3.8.4 優先度付き均等割付、§3.1.5 段落先頭始め括弧配置 `-sorane-paragraph-start-bracket: auto | flush | half-width | full-width`、段落最終行段落ち/1字残り防止 `-sorane-widow-chars: 2..=6`、横・縦共通）, 割注（`.sorane-warichu`/`.warichu` 縦組・横組両対応・禁則考慮 2 行均等分割・行末跨ぎ分割 §3.4.2・自動括弧付与 `-sorane-warichu-brackets: auto` §3.4.3）, 横書き2段ルビ・縦書きルビ・両側ルビ `<rtc>`・ルビはみ出し掛け込み（JLREQ §3.3.3・`ruby-overhang`: `auto` | `none`）・熟語/グループルビ統合制御（JLREQ §3.3.5・`ruby-merge`: `separate` | `collapse` | `auto`）・行頭肩付き/行末足付き揃え（JLREQ §3.3.4）・グループ/熟語ルビ行跨ぎ分割（`ruby-position: over | under`, `ruby-align: start | center | space-around | space-between`, `<rp>` 非表示, モノルビ対応）, 漢文訓点（縦組返り点 `.sorane-kaeriten`/`.kaeriten`・送り仮名 `.sorane-okurigana`/`.okurigana`・竪点 `.sorane-tateten`/`.tateten` および Unicode Kanbun `U+3190..=U+319F` 自動配置）, 基本版面・行取り・字取り（JLREQ §4.1.4/§4.1.6 見出し N 行取り `-sorane-gyodori: <integer>` とページ/段頭先行余白抑止 `-sorane-gyodori-trim: auto | start | none`・§4.1.7 字取り均等割付 `-sorane-jidori: <integer>`・§4.3.3 図版/アイランドの行グリッド整数倍スナップ・横・縦共通）

#### 段組み・色・印刷表現・PDF 規格（Phase 2, 5, v0.7–v1.5）

- 多段組み（Phase 5 / v0.7 / v1.3 / v1.5）: `column-count`（横組多段・縦組段組 `body` および `<section>` 等のスコープ段組対応）, `column-width`（CSS Multi-column §3.4 自動段数算出・`column-count` 併用上限対応）, `column-gap`, `column-rule`（横組縦罫・縦組段間横罫・`column-span: all` 自動クリップ対応）, `column-span`（横組・縦組両対応）, `column-fill`（`balance`, `auto`・横組・縦組両対応）
- 色・背景・装飾・2D 変形・合成・クリッピング・リスト: `color`, `background`, `background-color`, `background-image`（`linear-gradient()` / `repeating-linear-gradient()` / `radial-gradient()` / `repeating-radial-gradient()`・CMYK ストップ保持 / `url(data:...)`）, `background-size`, `background-position`, `background-repeat`, `border-style`（`solid`/`dashed`/`dotted`/`double`）, 四隅独立 `border-radius`, `box-shadow`（外影・`inset`・ブラー対応の決定的ベクタ描画）, `transform`（`translate*`/`rotate`/`scale*`/`skew*`/`matrix`）, `transform-origin`, `mix-blend-mode`（CSS Compositing 1 全 16 種・PDF `/ExtGState /BM` 出力）, `clip-path`（`inset()` / `circle()` / `ellipse()` / `polygon()` ベクタクリッピング・ブロックおよび画像対応）, `opacity`, `list-style`, `list-style-type`, `list-style-position`（`outside` ぶら下げ・`inside` 行内配置）, `visibility`（`hidden` 領域確保・子要素 `visible` 上書き）, `object-fit`, `aspect-ratio`（置換画像・自動高ブロック・`taffy` Flex/Grid 要素）, `print-color-adjust`
- CMYK / 特色 / 商業オフセット印刷・PDF 規格（Phase 5 / v0.8 / v1.1 / v1.2 / v1.3+）: `device-cmyk()`・`spot(..., device-cmyk(...))` 等の印刷用色空間指定（横書き・縦書き本文／ルビ／縦中横／割注／リーダーおよび線形・放射グラデーション共通）、ネイティブ 4ch CMYK JPEG パススルー（`/DCTDecode` + `/DeviceCMYK` 正規化 + 画像色空間プリフライト `cmyk_image_count`/`rgb_image_count`/`PF-04`）、`Separation /All` レジストレーションカラー対応トンボ、日本式二重トンボ（`@page { marks: japanese; }` / `-sorane-marks-style: japanese;`）・カラーバー・ページ情報、オーバープリント制御（`-sorane-overprint: auto | none | fill | stroke | all`、K100% 小文字自動オーバープリント `/OP`/`/op`/`/OPM 1`、白オーバープリント抑止 `PF-08`、縦書き含む）、ISO 19593-1 PDF Processing Steps（`-sorane-processing-step: structural-cutting | varnish | white | ...` による `/Type /OCG` レイヤ＋`/GTS_Metadata` 付与＋`/OCProperties` 生成）、商業面付け（見開き `spread` / 中綴じ小冊子 `booklet`・左綴じ/右綴じ縦書き対応・ノド補正 `creep`・背幅 `spine-width`・ノド側塗り足し自動クリップ・破線折りトンボ）、組版品質診断（`horizontal-line-overflow` / `page-content-overflow` / `loose-justified-line`）および非破壊 DTP デバッグオーバーレイ（`PrepressOptions::debug_overlay` / CLI `--debug-layout`・`PF-10` 警告）、WebPub／`sorane-mark.toml` プロジェクト／WASM（`options.prepress`・`options.pageLayout`・`preflightHtmlToJson`）への完全配線、PDF `/Catalog /PageLabels` 自動同期（前付けローマ数字・本文算用数字・付録英字）、PDF ビューア初期設定（縦書き・右綴じ自動 `/ViewerPreferences /Direction /R2L` および `/Catalog /PageLayout` の `PdfMetadata::page_layout` / CLI `--pdf-page-layout` / WASM `pageLayout`）、`PDF/A-2b`、`PDF/A-4`（PDF 2.0）、`PDF/X-4`（ISO 15930-7:2010 厳格準拠: `prtr` CMYK `GTS_PDFX` `/OutputIntents` + `/DestOutputProfile` 重複排除 + `/DeviceCMYK` 正規化 + ページ単位 CMYK 透明 `/Group` + 純黒 K 単版化 + 非圧縮 XMP `pdfxid:GTS_PDFXVersion`/`xmp:MetadataDate` + `/Info` 完全同期 + 無条件 `/TrimBox`・`/ArtBox` 排他 + リンク注釈自動抑止・添付ファイル禁止、内蔵 GWG 2022 プリフライト、CLI `--cmyk-profile` / `--output-intent-name` / `--marks-style` / `--color-bars` / `--page-info` / `--no-overprint-black` / `--overprint-black-max-pt` / `--imposition` / `--binding` / `--creep-mm` / `--spine-width-mm` / `--no-first-page-alone` / `--preflight` / `--preflight-json` / `--strict-preflight` / `--debug-layout` / `--pdf-page-layout` — 規範仕様: [`docs/prepress-pdfx4-spec.md`](prepress-pdfx4-spec.md)）、`PDF/UA-1` 厳密構造化タグ（`/Table`→`/Caption` 先頭配置・`/THead`・`/TBody`・`/TFoot`・`/L`/`/LI`/`/Lbl`/`/LBody`・`/Formula`・単調見出しレベル補正・装飾 `accent_bar` の `Artifact` 化・要素単位 `/Lang`）、検証済み規格での `ImageInterpolation` 無効化、および `veraPDF` + ISO 15930-7 自動監査（`scripts/verify-pdf-standards.sh`）

### 画面専用プロパティの扱い

`assets/sorane-mark.css`（`BASE_CSS`）は Web プレビューと印刷の双方を担うため、画面専用プロパティ（例: `cursor`, `transition`, `user-select`, `overflow-x`, `overflow-y`, `scroll-margin-top`, `outline*`, `appearance`, `pointer-events`, `-webkit-overflow-scrolling`, `filter`, `fill`, `stroke` 等）を含む。印刷組版エンジンではこれらをエラーとせず、**安全に無視（graceful ignore）** する契約とする。`sorane-dev/mark` 側の `tests/typesetting_conformance.rs`（および本リポジトリの `crates/sorane-typeset/tests/layout_and_css/phase1b_conformance.rs`）の静的検査では、`@media print` 内は厳格なサブセット許可リスト、`BASE_CSS` 全体は「サブセット許可リスト ∪ 画面専用無視リスト」で全プロパティの分類漏れを検知する。

### `font` 省略記法と HTML の文書情報

`font: italic 600 10pt/1.6 "IPAGothic", sans-serif` のように、サイズとファミリーを必須とし、行高を `/` の後に指定できる。サイズの前には `normal`、`italic`、`oblique`、`small-caps`、`bold`、1〜1000 の整数ウェイトを指定できる。行高には `normal`、正の数値・長さ・百分率を使う。システムフォント名だけの指定、角度付き `oblique`、幅キーワードには対応しない。

カスタムプロパティを解決してから、指定された優先順位で各プロパティに展開する。省略したスタイル、ウェイト、行高などは初期値に戻る。構文が解釈できない場合は宣言全体を無視する。

HTML から PDF を生成する場合、明示したタイトルと言語を優先し、未指定の項目を文書の `<title>` と言語から補う。`--strict-layout` の有無によってこの優先順位は変わらない。

### 明確な非目標（Out of Scope）

- JavaScript 実行・動的 DOM 操作・`fetch` 等のネットワーク取得
- CSS アニメーション / トランジション（`@keyframes`, `animation*`）
- `@container` コンテナクエリ、`:has()` セレクタ
- 対話擬似クラス（`:hover`, `:focus`, `:active`, `:checked` の動的遷移）
- 3D Transform、WebGL、複雑な `filter` / `backdrop-filter`
- CSS Subgrid、CSS Shapes / Exclusions、Quirks Mode

## soraneDocs Markdown タグ互換マトリクス

`sorane-dev/docs`（`ibis-formats/src/markdown/`）の主要タグ・フロントマターと、現在の `sorane-mark` の出力契約および CSS 組版へのマッピングを以下に整理する。ステータス凡例:

- `Supported`: 現在の `sorane-mark` で出力契約が確立済み
- `Gap (Phase 1)`: Phase 1 で `sorane-mark` 側または組版マッピング側へ追加予定（`tests/fixtures/typesetting/04-soranedocs-gaps.md` と `manifest.json` で自動追跡）
- `Out of Scope`: CSS 組版サブセットの対象外（またはセキュリティ方針により意図的に無効化）

### Front matter

| `soraneDocs` キー | `sorane-mark` 出力 / 解釈 | CSS 組版マッピング | ステータス |
| --- | --- | --- | --- |
| `title`, `subtitle`, `author`, `date`, `lang`, `description` | `<title>`, `<meta>`, タイトルページ (`role="doc-titlepage"`), `string-set` | `@page` 柱、`pdf` メタデータ、`html[lang]` | `Supported` |
| `size`, `paper`, `page`, `orientation` | `StandaloneOptions.page_size`（`size`/`paper`/`page` + `orientation` 合成） | `@page { size: ...; }` | `Supported` |
| `margin`, `margins`（文字列または `{top, right, bottom, left}`） | `StandaloneOptions.page_margin` | `@page { margin: ...; }` | `Supported` |
| `writing_mode`, `writing-mode`, `direction`, `text_direction` | `html.sorane-vertical`（`vertical` / `vertical-rl` / `tategaki` / `rl` / `tb-rl`） | `writing-mode: vertical-rl` | `Supported` |
| `audience`, `manual_profile`, `targets`, `vars`, `vars_file`, `vars_files`, `x-ibis-blocks`, `citation_style` (`ieee`/`apa`/`sist02`), `bibliography` | レンダリング前処理・コールアウト上書き・引用整形 | 前処理で確定後に組版へ投入 | `Supported` |
| `margin_top`, `margin_bottom`, `margin_left`, `margin_right`, `page.margins.*`, `page.size`, `page.columns`, `orientation` 単独指定 | `StandaloneOptions.page_margin` / `page_size` / `columns` | `@page { margin: ...; size: ...; }` / `column-count` | `Supported` |
| `columns`, `column_separator` | `StandaloneOptions.columns` / `column_separator` | `column-count`, `column-gap`, `column-rule`, `column-span` | `Supported` |
| `header`, `footer`（`{page}` / `{pages}` 対応）, `even_and_odd_headers`, `watermark` | `@page` マージンボックス、`@page :left/:right`、Base64 SVG Data URI `background-image` | マージンボックス・見開き柱・透かし背景 | `Supported` |
| `font`, `font_family`, `east_asian_font`, `font_size`, `page_grid`, `page_line_pitch`, `indent_paragraphs`, `hanging_indent`, `cover`, `design_system` | `StandaloneOptions`（`apply_metadata` / `from_metadata`）で印刷 CSS・メタタグ・`@page cover` 表紙へ反映（サニタイズ済み） | `font-family`, `font-size`, `line-height`, `text-indent`, `padding-inline-start`, `@page cover`, `data-design-system`, `sorane.page-grid` | `Supported` |
| `sensitivity`, `tlp`, `機密区分` 等の機密ラベル系キー | `StandaloneOptions.classification`、`<meta name="sorane.classification">`、表紙バッジ | `@top-center` / 表紙ラベル | `Supported` |

### 改ページ・セクション・段組みディレクティブ

| Markdown 記法 | `sorane-mark` 出力 HTML/CSS 契約 | CSS 組版マッピング | ステータス |
| --- | --- | --- | --- |
| `:::pagebreak` / `::: pagebreak` / `right` / `recto` / `left` / `verso` | `<hr class="sorane-pagebreak [sorane-pagebreak-right\|left]">` | `break-before: page \| right \| left` | `Supported` |
| `:::page landscape\|portrait\|wide\|cover\|colophon` | `<div class="sorane-page sorane-page-<name>" data-sorane-page="<name>" [role="doc-cover\|doc-colophon"]>` | `page: <name>` | `Supported` |
| スタンドアロン `::: columnbreak` / `:::columnbreak`（`:::columns` 外） | `<hr class="sorane-columnbreak" aria-hidden="true">`（AI Markdown 省略、Typst `#colbreak()`） | `break-before: column` | `Supported` |
| `::: section next-page\|odd-page\|even-page\|continuous\|next-column\|end [...]` | `<section class="sorane-section sorane-section-N [sorane-section-break-...]" data-sorane-section="sorane-sec-N" ...>` + 動的 `@page sorane-sec-N`（AI Markdown は展開のみ、Typst `#pagebreak()` / `#colbreak()`） | 名前付き `@page` 切替・`break-before`・`column-count`・`counter-reset: page` | `Supported` |

### 日本語インライン・文字基盤

| Markdown 記法 | `sorane-mark` 出力 HTML/CSS 契約 | CSS 組版マッピング | ステータス |
| --- | --- | --- | --- |
| `{漢字\|かんじ}`, `{親\|上\|下}`（青空文庫 `漢字《かんじ》` / `｜親文字《よみ》` は `--dialect aozora`） | `<ruby>親文字<rt>よみ</rt></ruby>`（両面ルビ `<rtc>` 対応） | ルビ組版（肩付き/中付き/はみ出し制御・`vertical-rl` 反対側 `<rtc>`） | `Supported` |
| `[傍点]{.em}`, `[傍点]{.emphasis}`（青空文庫 `《《傍点》》` は `--dialect aozora`） | `<span class="sorane-emphasis">` | `text-emphasis: filled dot` | `Supported` |
| `[25]{.tcy}` | `<span class="sorane-tcy">` | `text-combine-upright: all` | `Supported` |
| `[割注]{.warichu}`, `[頭]{.dropcap}`, `[SC]{.smallcaps}`, `[レ]{.kaeriten}`, `[ク]{.okurigana}`, `[―]{.tateten}`, `[保持]{.nobr}`, `[123]{.horizontal}` | `.sorane-warichu`, `.sorane-dropcap`, `.sorane-smallcaps`, `.sorane-*` | 縦組二行割注・先頭ドロップキャップ回り込み・漢文/組版装飾 | `Supported` |
| IVS 異体字シーケンス（`U+E0100`〜`U+E01EF`） | UTF-8 非破壊保持（ルビ親文字内も含む） | `harfrust` / `skrifa` OpenType cmap Format 14 そのまま描画 | `Supported` |

### 見出し・目次・脚注・参照・引用

| Markdown 記法 | `sorane-mark` 出力 HTML/CSS 契約 | CSS 組版マッピング | ステータス |
| --- | --- | --- | --- |
| `:::toc` / `::: toc`（`[TOC]` は `--dialect vfm`） | `<nav class="table-of-contents" role="doc-toc">` | `leader('.') target-counter(attr(href url), page)` | `Supported` |
| `::: bibliography` | `<section class="sorane-bibliography" role="doc-bibliography">` | 参考文献ブロック | `Supported` |
| `[^id]` 脚注・インライン脚注 `^[...]` | `InlinePaged`: `<span class="footnote" role="doc-footnote">` / `Endnotes`: 文末リスト | `float: footnote`, `@footnote`, `::footnote-call`, `::footnote-marker` | `Supported` |
| `[^en-...]` 文末注の自動分離 | 脚注と独立採番し、`InlinePaged` 時も `<section class="sorane-endnotes" role="doc-endnotes">` へ分離（`id="sorane-en-N"` / `role="doc-endnote"`） | 文末注セクション | `Supported` |
| `{#fig:id}` / `{#tbl:id}` / `{#eq:id}` / `{#sec:id}` + `@fig:id` 等 | `<a class="sorane-xref" href="#...">`（`sectionize: true` 時） | `target-counter(attr(href url), page)` | `Supported` |
| `[@key]`, `{{cite:...}}`, 型付き参照 `[[req:...]]`, `[[term:...]]`（Obsidian `[[...]]` / `![[...]]` は `--dialect obsidian`） | アンカーリンク・引用リスト整形 | 相互参照・文献リスト | `Supported` |
| 段落属性 `{#id align=left\|center\|right\|justify\|both\|distribute}`（`text-align=` 含む） | `<p id="..." class="sorane-align-...">`（`{{seq:...}}` 段落は既存の `align="..."` 互換維持） | `id` 属性と `text-align` / `text-align-last` | `Supported` |
| `::: bibliography <locale>` | `<ol class="bibliography ..." lang="..." data-locale="...">`（BCP 47 / Word LCID `1041`→`ja-JP` 等対応） | ロケール指定付き参考文献 | `Supported` |

### コンテナ・コールアウト・エディション・表・メディア

| Markdown 記法 | `sorane-mark` 出力 HTML/CSS 契約 | CSS 組版マッピング | ステータス |
| --- | --- | --- | --- |
| `:::note`, `:::tip`, `:::important`, `:::warning`, `:::caution`, `:::details`（`+`/`-` 折りたたみ対応。旧 `:::info`/`:::message`/`:::danger`/`> [!NOTE]` は `--dialect`） | `<aside class="callout callout-*">` / `<details class="callout callout-*">` | 5 トーン既定色・縦組 `<details>` クローム・`break-inside: avoid` | `Supported` |
| `:::theorem`, `:::lemma`, `:::proposition`, `:::corollary`, `:::proof`, `:::epigraph`, `:::frontmatter`〜`:::backmatter`, `:::tabs`/`:::tab`, `:::steps`, `:::columns`/`:::column`, `:::cards`/`:::card`, `:::lead`, `:::center`, `:::align`, `:::requirement` | 各種セマンティックコンテナ（`.sorane-qed`, `data-matter`, 印刷時 `tabs` は全パネル展開） | Block / Grid / 右寄せ `.sorane-qed` フロート・`break-inside: avoid` | `Supported` |
| エディション制御（`:::internal-only`, `:::redacted`, `:::answer`, `:::instructor-only`, `:::only`, `:::exclude`, `:::include`, `:::handout`, `:::notes`） | 前処理で選択・伏せ字化 | 選択済み本文を組版 | `Supported` |
| 定義リスト（`<dl><dt><dd>`）、`:::figure`（`:float: snap-block` 含む）・`:::math`（MyST `{...}` 記法は `--dialect myst`） | 標準 HTML 要素・フロートヒント出力 | Block / `break-after: avoid`（`<dt>`）・ページ端スナップ | `Supported` |
| GFM テーブル + `<!-- colspan:N -->` + `<!-- vmerge:start/continue -->` + `<!-- nested-table -->` | `<table>` + `colspan`/`rowspan` + ネスト表 | `display: table`, `thead { display: table-header-group; }`, `tr { break-inside: avoid; }` | `Supported` |
| 数式（`$...$`, `$$...$$`） / 図表 `svg` フェンス | MathML / `<figure class="diagram diagram--svg"><img src="data:image/svg+xml;base64,..."></figure>` | `krilla-svg` によるベクター埋め込み | `Supported` |
| セキュリティブロック（`:::finding-summary`, `:::ioc`, `:::timeline`） | `<section class="sorane-finding-summary\|sorane-ioc\|sorane-timeline">` + IoC 表・時系列リスト（AI 出力時は平文ラベル整形） | `break-inside: avoid`・表/リスト組版 | `Supported` |

### インライン装飾・生 HTML タグ

| 記法 / タグ | `sorane-mark` 出力契約 | 備考・ステータス |
| --- | --- | --- |
| `==highlight==`, `++underline++`, `^sup^`, `~sub~`, `~~strike~~` | `<mark>`, `<u>`, `<sup>`, `<sub>`, `<del>` | `Supported` |
| CriticMarkup（`{++...++}`, `{--...--}`, `{~~...~>...~~}`, `{>>...<<}`, `{==...==}`） | `accept` / `reject` / `review` モード出力 | `Supported` |
| `<kbd>...</kbd>` | `<kbd>` 要素として安全にエスケープ変換（`inline::keycaps`） | `Supported` |
| 表セル内の `<br>` / `<br/>` / `<br />` | `<br>` 要素として許可 | `Supported` |
| その他の生 HTML（`<b>`, `<i>`, `<u>`, `<sup>`, `<sub>`, `<ruby>`, `<nobr>`, `<span>`, `<div>`, `<center>`, `<details>` 等） | `src/render.rs` で XSS 防止のためプレーンテキストへエスケープ | `Gap (Phase 1)`（安全な許可リスト方式の導入要否を Phase 1 で判断。`<script>`/`<style>` 等は `Out of Scope`） |

※ 本仕様では、組版エンジンの入力 HTML としては `<br>`, `<b>`/`<strong>`, `<i>`/`<em>`, `<u>`, `<del>`/`<s>`, `<ins>`, `<sup>`, `<sub>`, `<mark>`, `<kbd>`, `<ruby>`/`<rt>`/`<rp>`, `<nobr>`, `<a>`, `<img>`, `<span>`, `<div>`, `<center>`, `<details>`/`<summary>`, `<figure>`/`<figcaption>`, `<table>`, `<dl>`/`<dt>`/`<dd>`, `<section>`/`<article>`/`<aside>`/`<header>`/`<footer>`/`<nav>`/`<main>` を受け入れ対象とする。一方、現在の `sorane-mark` は生 HTML を原則エスケープするため、Markdown 入力では `sorane-mark` 固有記法（`{漢字|かんじ}`, `[25]{.tcy}`, `==...==`, `++...++`, `^...^`, `~...~`, `:::details` 等）の使用を基本とする。

### 校正差分の判定範囲

`--diff-against` の比較元に WebPub ディレクトリ、`publication.json`、`sorane-mark.toml` を指定できる。両版に同じコマンドライン設定を使い、章・スタイル・画像は各版のルートを基準に読み込む。`--diff-html`、`--diff-pdf`、`--diff-json` は別ファイルに書き出す。配布用 PDF に赤字は入らない。EPUB 出力との同時指定はエラーになる。

```sh
sorane-typeset --auto-fonts --lang ja --diff-against old/ --diff-html review.html \
  --diff-json changes.json --diff-pdf redline.pdf -o book.pdf new/
```

`--diff-html` の本文候補は `diff_text_across_pages` で求める。新旧で各1回現れる行から順序を保つ最長の対応列を選び、対応点の間で先頭・末尾が一致する行を外す。ページをまたぐ位置の変化を吸収し、追加・削除では反対側の近くの行を参考に表示する。再折り返しや反復の多い部分は候補に残る。見出しレベル1の「目次」「索引」「Contents」「Table of Contents」「Index」は別タブにまとめる。図・装飾・位置の差は全ページの差分と赤字 PDF で確認する。ページ番号は1始まりの物理ページである。

HTML は単体で閲覧できる。「この箇所のリンク」のフラグメントは同じレポート内の項目を示す。再生成時に項目番号は変わり得る。同じディレクトリに出力した改訂版と赤字 PDF へのリンクも表示する。旧版の本文が含まれるため、原稿と同じ管理区分で扱う。判定・メモ・任意の計測時間は JSON で明示的に保存し、同じ比較結果で読み込める。タブが非表示になると計測を一時停止する。編集ソフトでの手直し時間は別に記録する。

`--diff-against` は組版後の `FragmentTree` をページ単位で比較する。本文は行の文字列で対応付け、文字色、フォントID、サイズ、字形・送り、回転、可変軸の変更も報告する。対応する行・画像の位置だけが変わった場合は、2pt を超える移動を `Moved` とする。罫線、下線、背景、柱などの描画命令の変更はページごとにまとめ、用紙寸法、裁ち落とし、トンボの変更も `Modified` に含める。文字列のない変更では `old_text` と `new_text` を省略する。

`identical` はこの比較で検出した差分がないことを示す。フォントファイルの実体、出力時の色変換やメタデータなど、組版後の描画命令に含まれない要素の検証には、最終成果物の比較を併用する。

## Phase 0 Conformance テスト体系と検証ゲート

Phase 0 の検証資産は `tests/fixtures/typesetting/` と `tests/typesetting_conformance.rs` で構成する。

### フィクスチャ構成

- `tests/fixtures/typesetting/manifest.json`: 各フィクスチャの `RenderOptions` / `StandaloneOptions`、必須 HTML / CSS アサーション、および `tracked_gaps` を保持する機械可読マニフェスト。
- `01-horizontal-book.md`: 横書き技術書（表紙・目次・相互参照・文献・複数段落脚注・テーブル結合・名前付きページ・コールアウト・タブ・段組み・カード・要件ブロック・数式・SVG・コードブロック）。
- `02-vertical-ja-book.md`: 縦書き日本語書籍（ルビ 3 記法・傍点・縦中横・IVS `U+E0100`/`U+E0101`・禁則/約物ストレス文・脚注・左右改ページ・横書きアイランド）。
- `03-soranedocs-compat.md`: 現行 `sorane-mark` で互換達成済みの `soraneDocs` 記法群（`HeadingIds::Docs`、`x-ibis-blocks`、`vars`、`sist02`、段組み/柱/透かし/機密区分/見開き設定、`::: section` 動的 `@page`、コールアウト、`::: pagebreak`、単独 `::: columnbreak`、段落属性 `{#id align=...}`、文末注 `[^en-*]` 分離、`[...]{.emphasis}`、セキュリティブロック `:::finding-summary` / `:::ioc` / `:::timeline`、`::: bibliography <locale>`、インライン装飾、CriticMarkup、`<kbd>`、定義リスト、表結合）。
- `04-soranedocs-gaps.md`: かつて追跡していた Tier 3 セキュリティブロック（`:::finding-summary`、`:::ioc`、`:::timeline`）の解消確認用回帰フィクスチャ。
- `05-webpub-multi/`: 複数章（`01-ch1.md`, `02-ch2.md`, `03-colophon.md`）による Web Publication Manifest (`publication.json`) および `vivliostyle.config.js` 生成検証用。

### 5 つの自動検証ゲート（Phase 0–5）

1. **バイト単位決定論ゲート**: 全フィクスチャ（`01`〜`03`）を 2 回レンダリングし、診断ゼロかつバイト列が完全一致することを検証する。
2. **CSS サブセット静的検査ゲート**: `cssparser` を用いて生成済み `<style>` および `build_paged_media_css` 全組み合わせを走査し、構文エラー（`BadString` / `BadUrl` / 不正トークン）ゼロと、許可リスト逸脱プロパティゼロを検証する。
3. **HTML/CSS 契約・日本語/IVS 保持ゲート**: マニフェスト定義の必須出力（`role="doc-*"`, `float: footnote`, `target-counter()`, `writing-mode: vertical-rl`, `text-combine-upright: all`, `text-emphasis`, `line-break: strict`, `hanging-punctuation: allow-end`）および IVS 文字（`葛\u{E0100}飾区`, `葛\u{E0101}城市`, `渡邉\u{E0100}`）の完全保持を検証する。
4. **`soraneDocs` 互換 & ギャップ追跡ゲート**: `03-soranedocs-compat.md` の互換動作と、`04-soranedocs-gaps.md` のセキュリティブロック解消（`tracked_gaps: []`）を検証する。
5. **PDF テキスト抽出・IVS 復元・幾何監査ゲート（`crates/sorane-typeset/tests/pdf_and_prepress/phase12_audit_and_gate5.rs`）**: `hayro_syntax` を用いた Pure Rust PDF テキスト抽出により、縦書き `/ToUnicode` CMap・`/ActualText` 経由の IVS 復元、本文/図表の重なりゼロ・余白はみ出しゼロ・`.notdef` ゼロ、および `hayro` ラスタライズ検証を実施する。

## Phase 1〜5 ロードマップ要約

| Phase | 目標 | 主な完了条件 |
| --- | --- | --- |
| **Phase 0（完了対象）** | 仕様凍結 & Conformance 基盤 | 本仕様書、`manifest.json`、フィクスチャ 01–05、`typesetting_conformance.rs` が全通過 |
| **Phase 1** | Parse / Cascade / 論理 Box Tree + ギャップ解消 | `@page`/GCPM パーサ、論理軸正規化、`04-soranedocs-gaps.md` の主要ギャップ解消（Tier 1・2・3 完了） |
| **Phase 2** | 横書き Fragmentation MVP | Block/Inline/List/画像/SVG のページ分割、柱・ノンブル、`krilla` PDF/UA-1 出力（`01` 通過） |
| **Phase 3** | 表分割・脚注・多パス収束 | `thead` 繰り返し、`float: footnote` 動的版面縮小、`target-counter()`/`leader()` 収束、局所 `taffy` 委譲 |
| **Phase 4** | 縦書き・日本語組版コア | `vertical-rl`、UAX #50、`harfrust` / `skrifa` 縦書きシェーピング、ルビ・縦中横・圏点・JLREQ 禁則・IVS（`02` 通過） |
| **Phase 5** | 商業出版・WebPub 仕上げ | Page Floats、Multi-column ページ跨ぎ、`bleed`/`marks`、CMYK/特色、PDF/A・PDF/X、`05-webpub-multi` 連結出力 |

## 実装ステータス（`crates/sorane-typeset`）

本仕様に基づく Pure Rust 組版エンジンは [`crates/sorane-typeset`](../crates/sorane-typeset/README.md)（`MIT OR Apache-2.0`）として実装済みである。

- **Phase 1–5（PR #55）**: HTML5/CSS Paged Media パース・論理 Box Tree、横書き/縦書き Fragmentation、テーブル繰り返し `thead`、動的脚注領域、`taffy` Flex/Grid、多パス収束、`bleed`/`marks`、CMYK/特色、`PDF/A-2b` / `PDF/UA-1`、WebPub 連結出力
- **モジュール分割・視覚仕上げ（PR #56）**: `layout/` 6 モジュール分割、`BoldItalic`、`text-decoration`、インラインチップ、両端揃え、コンテンツ駆動テーブル幅、PNG/JPEG/WebP アスペクト比維持
- **CLI & WASM 配布（PR #57–#58）**: 単体 CLI `sorane-typeset`（`--features cli`）、`wasm32-unknown-unknown` バインディング（`full` / `compact`）、`@sorane/typeset` JS/TS ラッパー、ネイティブ/WASM バイト一致 CI
- **表現力・フォント・シンタックスハイライト（PR #59–#60）**: `var()`、`border-radius`、片側アクセントボーダー、`line-height`/`text-indent`/`letter-spacing`、名前付きフォントファミリー、インライン `@font-face`、`<pre><code>` `.hl-*` ハイライト保持
- **ページ跨ぎ装飾・サイズ制御・厳密な `avoid`（PR #61）**: `box-decoration-break`、横/縦書きコンテナフレームスタック、`width`/`max-width`/`margin: auto` 中央揃え、スナップショット＆リトライ方式の `break-inside: avoid`
- **Pure Rust MathML 2D 組版（PR #62）**: `<mfrac>`, `<msup>`, `<msub>`, `<msubsup>`, `<mmultiscripts>`, `<msqrt>`, `<mroot>`, `<munder>`, `<mover>`, `<munderover>`, `<mtable>`, 伸縮ベクター括弧、大型演算子中央揃え、Plane-1 フォールバック
- **縦書き JLREQ 深化・`sorane-preview` PDF 出力連携・ドキュメント整備（PR #63）**: 連続約物詰め（JLREQ §3.1.4）、和欧間アキ（§3.2.2）、ルビ `space-around`/`space-between`、縦組み両端揃え、`sorane-preview` `/export.pdf` 連携、[`crates/sorane-typeset/README.md`](../crates/sorane-typeset/README.md) 整備
- **リリース同梱・WASM サイズ予算・クロス OS `--auto-fonts`（PR #65）**: 配布アーカイブへの `sorane-typeset` 同梱、`@sorane/typeset` WASM サイズ予算ゲート、macOS/Windows フォント候補追加
- **Gate 5 PDF テキスト抽出/IVS 復元監査・実文書ドッグフーディング修正・残存 `soraneDocs` ギャップ解消（PR #67）**: `taffy` Flex/Grid 内の置換画像・MathML サイズ計測＆重なり解消、`:::finding-summary` / `:::ioc` / `:::timeline` および `::: bibliography <locale>` 対応、Pure Rust `/ToUnicode`・`/ActualText` 抽出による Gate 5 検証スイート（`phase12_audit_and_gate5.rs`）追加
- **OpenType `MATH` v1.0 対応・`math/` 分割（PR #70）**: `math.rs` を 5 モジュール（`mod`, `opentype`, `parse`, `operators`, `layout`）へ分割し、`skrifa` 経由の Pure Rust OpenType `MATH` v1.0 テーブルパーサ（`MathConstants`, `italicsCorrection`, `topAccentAttachment`, `MathVariants`）と検証スイート（`phase13_opentype_math.rs`）を追加
- **モジュール分割・JLREQ §3.1.5/§3.3・GCPM `running()`・一般 CSS Counters（PR #71）**: `style.rs`（`style/{mod,types,cascade,page}.rs`）および `layout/horizontal.rs`（`layout/horizontal/{mod,inline_collect,replaced}.rs`）のモジュール分割、行頭始め括弧半角起こし（JLREQ §3.1.5 / 縦・横）、熟語ルビはみ出し制御（JLREQ §3.3）、`position: running(<ident>)` + `content: element(<ident> [, policy])`、`string()` ポリシー（`first` / `start` / `last` / `first-except`）、スコープ付き CSS Counters（`counter-reset` / `counter-set` / `counter-increment` / `counter()` / `counters()` / カウンタスタイル、`phase14_jlreq_gcpm_counters.rs`）を実装
- **フロントマター組版キー・表紙・ぶら下げインデント対応**: `font` / `font_family` / `east_asian_font` / `font_size` / `page_grid` / `page_line_pitch` / `indent_paragraphs` / `hanging_indent` / `cover`（`@page cover`） / `design_system`（`gov` / `academic` / `book` / `common` プリセット）を `StandaloneOptions`（`apply_metadata` / `from_metadata`）と `sorane-typeset` CLI に配線し、`sorane-typeset` で横・縦両方の負の `text-indent`（ぶら下げインデント）に対応
- **段落最適化・OpenType フィーチャ・CSS Text 4・シェーピングキャッシュ（Phase 16 / v0.5.0）**: `FontBundle` 決定論的 charmap/IVS/raw フォント単位シェーピングキャッシュおよび `ShapingSession`、`font-feature-settings` / `font-variant-{ligatures,numeric,east-asian,caps}`、`@font-face` `unicode-range`、ルビ用 OpenType `ruby` GSUB、`text-spacing-trim`（`normal` / `space-all` / `space-first` / `trim-start`）＋ `text-autospace`（`normal` / `no-autospace` / `ideograph-alpha` / `ideograph-numeric`）、`palt`/`vpal` 二重詰め防止の残余アキ正規化、および固定小数点 `1/64 pt` 決定論的 Knuth-Plass / バランス改行エンジン（`src/linebreak/`、`text-wrap: pretty | balance | nowrap`、手動 `&shy;`、横・縦両対応、`phase16_knuth_plass_and_opentype.rs`）を実装
- **自動ハイフネーション・両側/グループルビ・`vertical-lr`・傍注・光学マージン（Phase 17 / v0.6.0）**: Pure Rust Liang 自動ハイフネーション（`hyphens: auto`、`hyphenation` feature 分離）、両側 `<rtc>` ルビ＆グループ/熟語ルビの行跨ぎ分割、`vertical-lr` の実左→右ブロック進行、外余白傍注（`float: sidenote`・衝突回避＆狭余白フォールバック）、横組光学マージン補正（`hanging-punctuation` 複合キーワード）、CSS 忠実見出し（`phase17_v06_jlreq_and_hyphens.rs`）を実装
- **表現力拡張・フロート/位置決め/段バランス・数式深化・縦書き対照表拡張（Phase 18 / v0.7.0）**: `border-style`（`dashed`/`dotted`/`double`）、4 隅個別 `border-radius`、`background-image`（`linear-gradient(...)` / `url(data:...)`）、インライン `float: left | right` 回り込み＋ `clear`、`position: relative | absolute`、`column-fill: balance`、OpenType `MathKern` 4 隅階段カーニング、`<mlabeledtr>` 右/左揃え数式番号、長大ディスプレイ数式の演算子位置での自動複数行折返し、および `sorane-vertical-comparison` 縦書き対照表セル内の画像/SVG・入れ子表・脚注のネイティブ配置（`phase18_v07_expressiveness_math_and_comparison.rs`）を実装
- **Variable Fonts・商業印刷規格・索引・複数脚注ストリーム・BiDi（Phase 19 / v0.8.0）**: OpenType `fvar` Variable Fonts（`font-variation-settings` / `font-optical-sizing: auto | none` / 連続 `wght` 軸）、`PDF/A-4` / `PDF/X-4`（CMYK ICC `/DestOutputProfile` + `/S /GTS_PDFX` `/OutputIntents` + `/GTS_PDFXVersion`）・厳密 `PDF/UA-1`（`/L`/`/LI`/`/Lbl`/`/LBody`・`/Formula`・要素単位 `/Lang`）、巻末索引生成（`data-index` / `data-index-sub` / `data-index-sort`、`role="doc-index"`、重複排除・ページ範囲圧縮・クリック可能リンク）、複数独立脚注ストリーム（`float: footnote(<name>)` / `data-footnote-stream`）、および Pure Rust UAX #9 BiDi（`direction: rtl` / `dir="rtl"` / `unicode-bidi` / 括弧鏡像反転 / L2 視覚並べ替え、`phase19_v08_varfonts_standards_index_bidi.rs`）を実装
- **大規模スケーラビリティ・視覚回帰・堅牢化・API 安定化（Phase 20 / v1.0.0）**: `SelectorIndex` によるセレクタ索引化、`OnceLock` キャッシュ済み UA スタイル、`O(1)` 投機的スナップショット戻しによる 300〜1,000+ 頁対応、`IR_SCHEMA_VERSION = 1` / `ENGINE_VERSION` 契約、`hayro` 自動ラスタ監査＆ファジング（`phase20_v10_scale_visual_fuzz_and_api.rs`）、ライブラリ／CLI 双方での `#![forbid(unsafe_code)]`、公開列挙型の `#[non_exhaustive]` 化、CSS/フォント/WebPub/PDF/WASM の境界堅牢化（`v1_security_hardening.rs`）を実装
- **書籍組版対応（Phase 21）＆ `sorane-mark 1.0` 直接組版（Phase 22）**: 再帰的 CSS `@import` 展開、`calc()` / `min()` / `max()` 長さ計算、`object-fit: contain | scale-down`、`columns` ショートハンドおよび `<ul>` / `<ol>` バランス多段組み、`@page` 内での `:root` カスタムプロパティ（`var(--...)`）解決、明示高さ / `min-height` 指定の表紙 Flexbox・入れ子 Flex/Grid（行バンド改ページを保持）、SVG `<foreignObject>` フォールバック（`svg_compat.rs`）、階層化 PDF アウトライン、`::before`/`::after` `float: footnote` とカウンタ重複抑止、`nowrap` 表列の最小幅保持、WebP `data:` URI、末尾空白ページ抑止、WebPub `.md`↔`.html` リンク正規化＆ローカル画像インライン化、`sorane-mark.toml` `[publication]` 直接組版、および `--allow-safe-html`（`<div class="cover">` / `<span id="idx-...">` / 見出し `{.no-number}` / 単独画像 `{.figure}`）を実装（`phase21_book_readiness.rs`, `phase22_soranemark_direct.rs`）
- **v1.1 基盤品質強化（Step 1–2）**:
  - **Step 1（PDF 規格外部検証・基準測定）**: `scripts/verify-pdf-standards.sh`（`veraPDF` `2b`/`4`/`ua1`/`2b+ua1` + ISO 15930-7 `PDF/X-4` 構造監査）、CI `pdf-standards-audit` ジョブ（`--require-verapdf`）、CLI `--cmyk-profile` / `--output-intent-name`、検証済み規格での `ImageInterpolation` 無効化、`PDF/X-4` 無条件 `/TrimBox`・非圧縮 XMP（`pdfxid:GTS_PDFXVersion`・決定論的 ID・`/ModDate`）、`PDF/UA-1` 単調見出しレベル補正＆装飾 `accent_bar` の `Artifact` 化、7 原型コーパス幾何監査（`v11_standards_and_quality_audit.rs`）、およびベンチマーク（`examples/bench_corpus.rs`）を追加
  - **Step 2（テーブル拡充・縦書き `lang`/傍注・JLREQ 深化）**: `<caption>` / `caption-side`（`top` / `bottom` / `block-start` / `block-end`）、複数ページ `<tfoot>` 繰り返し（非最終ページの複製を `Artifact` 化）、`<colgroup>`/`<col>` および単一列セル幅ヒント、縦書き内水平アイランド表への共通適用、縦書き run 単位 `lang` の PDF/UA-1 `/Lang` 伝播（対照表含む）、縦書き `float: sidenote` のインラインフローからの抽出、および JLREQ 文字分類拡張（ノノカギ `U+301D`–`U+301F`、二の字点 `U+303B`、くの字点 `U+3033`/`U+3034`+`U+3035`）を実装（`v11_step2_tables_vertical_jlreq.rs`）
- **v1.2 完成仕上げ（Track 1–3）**:
  - **Track 1（CSS 忠実度）**: `table-layout: fixed | auto`、`border-collapse` / `border-spacing`、セル `vertical-align`、`text-transform`、`white-space: pre-line`、`quotes` / `<q>`（`open-quote` / `close-quote`）、`visibility: hidden`（領域確保・子要素 `visible` 上書き）、`aspect-ratio`（置換画像・ブロック・`taffy` 要素）、`footnote-display: inline | compact` 横並びパッキングを実装（`v12_track1_css_fidelity.rs`）
  - **Track 2（縦書き頭注・PDF/UA-1 テーブル構造）**: 縦書き `float: sidenote` の天マージン頭注配置（`vertical-rl`/`vertical-lr` X 軸衝突回避・狭余白時の下部脚注退避）、および `PDF/UA-1` `Tag::Caption`（`Table` 先頭子要素配置）・`Tag::THead` / `Tag::TBody`（`<th scope="row">` 維持）/ `Tag::TFoot` 構造化タグを実装（`v12_track2_vertical_sidenote_pdfua_table.rs`）
  - **Track 3（高速化・リリース CI 改善・仕様適合テスト）**: ロックフリー ASCII カバレッジビットマスク、ゼロアロケーション `simple_shapes` キャッシュ検索・`measure_run_advance_full`、`PendingLine::finish` での 1 回シェーピング化、ドキュメント単位 `ShapingSession` 再利用、ホットループの `LayoutBox::clone()` 除去により、ビット同一出力のまま 330 頁ベンチマーク（`bench_corpus --release`）のページネーションを `437.19 ms → 162.25 ms`（2.70×、総計 `693.35 ms → 298.91 ms`）に高速化。あわせて `release.yml` の `aarch64-apple-darwin` を `macos-15` へ変更し、仕様書↔カスケード適合テスト（`v12_track3_spec_conformance.rs`）を追加
- **見出し自動採番・多階層目次基盤（Phase 23）**: UA スタイルシート `[hidden] { display: none; }`、任意カウンタ対応 `target-counter()` および `target-counters()`（多パス収束・speculative undo）、`webpub.rs` での複数章重複見出し ID スコープ化（`wp-c{idx}-{id}`）＆ `data-matter`/`data-matter-start`/`data-numbered`/`data-toc` 透過、エンジン内蔵 `<nav role="doc-toc" data-toc-auto>` 多階層自動展開、および縦書き `leader()` 対応を実装（`phase23_heading_numbering_and_toc.rs`）
- **JLREQ 行組版コア深化（§3.1 / §3.8）**: `iter_ivs_clusters` での結合濁点・半濁点（`U+3099`/`U+309A`）クラスタ保護、`JlreqDetailedClass`（`cl-01`–`cl-19` コア文字クラス）と前置/後置記号（`¥100`・`20℃`）の分離禁止、句読点＋中点（`-0.50em`）約物詰め、JLREQ §3.1.7 区切り約物（`！？‼⁇⁈⁉`）後アキ（和文/欧文前 `+1.0em`、始め括弧前 `+0.5em`、閉じ括弧/約物/全角空白前 `0.0`）、§3.8.2–§3.8.3 追い込み優先の 3 段階行調整（行末半角→行内約物アキ→和欧間/区切り約物アキ、最小 `0.5em` 保証）、§3.8.4 優先度付き均等割付（第 1 優先の約物/和欧間アキを `0.25em` 上限まで先行伸長し残余のみ漢字・仮名間へ配分）、および §3.1.5 段落先頭始め括弧配置（`-sorane-paragraph-start-bracket: auto | flush | half-width | full-width`）を横組・縦組双方に実装（`jlreq_line_composition.rs`）
- **JLREQ 横縦対称性・ルビ/割注/縦組柱深化（§3.3 / §3.4 / §3.5 / §2.6）**: 横組 `text-emphasis`（圏点・傍点の中央配置＆アセント自動拡張、§3.5）、横組ルビの親文字はみ出し掛け込み（§3.3.3：仮名最大 1 ルビ文字・漢字最大 0.5 ルビ文字・約物 0）および横組・縦組共通の行頭肩付き/行末足付き揃え（§3.3.4）、横組割注（`.sorane-warichu`/`.warichu` による禁則考慮 2 行均等分割、§3.4）、および `@page` マージンボックスの縦組対応（`writing-mode` / `text-orientation` / `text-combine-upright` 解析と縦組文書での `@left-*`/`@right-*` 自動縦組小口柱・縦中横ノンブル、§2.6）を実装（`jlreq_parity_ruby_warichu_hashira.rs`）
- **JLREQ 基本版面・行取り/字取り・縦組段組深化（§2.3 / §4.1.6 / §4.1.7 / §4.3.3）**: 横組・縦組見出しの N 行取り（`-sorane-gyodori: 1..=16` による行グリッド基準の整数倍帯域確保・中央配置・後続本文行の再整列、§4.1.6）、横組・縦組見出し/段落の字取り均等割付（`-sorane-jidori: 2..=64` による 2 文字見出し含む厳密 M 文字幅割付と `text-align` 連動配置、§4.1.7）、横組 SVG/ラスタ図版および縦組水平アイランド領域の行グリッド整数倍スナップ＆中央配置（§4.3.3）、および縦組 `column-count` 多段組（`body` 指定対応および `<section>` 等のスコープ段組・段間横罫・改ページ跨ぎ保持・一段組自動復帰、§2.3）を実装（`jlreq_kihon_hanmen_grid.rs`）
- **OpenType 縦組・見開き/折り丁・モダンフォント／Beyond 64K 基盤・`harfrust` 移行**: `break-before`/`break-after` の `recto`・`verso`（縦組右綴じ時の奇数頁=:left 厳密対応）と `@page :blank` 挿入白紙マスタ適用修正、多折り丁ブックレット面付け（`signature_pages` / CLI `--signature-pages`）および背丁ステップマーク（`collation_marks` / CLI `--collation-marks`）、`text-spacing-trim: trim-all`（`halt`/`vhal`/`vkrn` OpenType 機能自動連動）・縦組 `font-variation-settings` 完全対応・`vert` GSUB 欠如フォントでの UAX #50 `Tr` 90° 回転フォールバック、OpenType `SVG ` カラーフォント描画（`krilla_svg::render_svg_glyph`）、`FontFormatCapabilities`（`CFF2` / `COLR` v0-v1 / `SVG ` / `sbix` / `CBDT` / `fvar` / `avar` v2 / Beyond 64K `num_glyphs > 65_535` 検査）、GID > 65,535 の安全ベクタアウトライン PDF ブリッジ、およびテキストシェーパの `rustybuzz` → `harfrust 0.16`（HarfBuzz 15.2 Pure Rust 移植・ネイティブ 32-bit `GlyphId`・ゼロコピー `Blob::Shared`・`#![forbid(unsafe_code)]`）移行を実装（`jlreq_opentype_spread_modern_fonts.rs`）
- **JLREQ 残余ギャップ完全解消（傍線・圏点・縦組多段・割注・ルビ・合印・禁則/段落ち・中央ベースライン・漢文訓点）**: `text-decoration-style`（`solid`/`double`/`dotted`/`dashed`/`wavy`）・`text-decoration-color`・`text-underline-position`（`under`/`left`/`right` 縦組左右傍線）と `text-emphasis-position`/`text-emphasis-color`・JLREQ §3.3.9 句読点/括弧圏点除外・ルビ対向側自動退避、縦組多段組の `column-span: all`（段間横罫の自動クリップ付き）・`column-fill: balance`（二分探索バランス配置）・行取りページ/段頭先行余白抑止（`-sorane-gyodori-trim: auto | start` / `margin-trim: block | block-start`、§4.1.4/§4.1.6）、横組・縦組割注の行末跨ぎ分割（§3.4.2）と自動括弧付与（`-sorane-warichu-brackets: auto`、§3.4.3）、CSS Ruby `ruby-overhang: auto | none`（§3.3.3）および `ruby-merge: separate | collapse | auto`（モノ/グループ/熟語ルビ、§3.3.5）、縦組脚注合印の正立肩付き縦中横描画（§4.2.5）、JLREQ 付録 A 拡張クラス（`cl-09` 繰返し記号・`cl-10` 長音記号・`cl-24`/`cl-25` 数字/単位記号・`cl-26` 欧文空白）と `line-break: strict | normal | loose` 差別化、段落最終行段落ち/1字残り防止（`-sorane-widow-chars: 2..=6`、横・縦共通）、OpenType `BASE`/`OS/2` による縦組横転欧文の中央ベースライン精密配置（`FontBundle::face_central_baseline_offset_em`、§3.2.1）、および縦組漢文訓点（返り点 `.sorane-kaeriten`・送り仮名 `.sorane-okurigana`・竪点 `.sorane-tateten`・Unicode `U+3190..=U+319F` 自動配置）を実装（`jlreq_advanced_polish.rs`）
- **商業出版機能強化（合成フォント・文字組みプリセット・Pure Rust ICC 分版・見開き図版/台割/柱制御・五十音索引・赤字校正差分・COLR/PDF/X-6）**: `@font-face` 合成フォントメトリクス（`size-adjust` / `ascent-override` / `descent-override` / `line-gap-override` / `-sorane-baseline-shift`、横・縦両対応）と文字組みアキ量プリセット（`-sorane-mojigumi-preset: standard | yakumono-hankaku | gyomatsu-hankaku | gyomatsu-zenkaku`）、Pure Rust ICC RGB→CMYK 自動分版 CMM（`src/pdf/cmm.rs`：ICC v2/v4 `mft1`/`mft2`/`mBA `・4 種の Rendering Intent・Adobe BPC・ベクタ/グラデーション/FlateDecode ラスタ変換）、単版分版プレビュー（`SeparationPlate` / `--separation-plate`）・TAC ヒートマップ（`--tac-heatmap`）・スタンドアロン HTML 入稿チェック証明書（`preflight_report_to_html` / `--preflight-report-html`）、見開きノド跨ぎ図版（`-sorane-spread-span: both` / `.sorane-spread-figure` / `data-spread-span="both"`、LTR/RTL 縦組両対応）・台割診断（`FragmentTree::analyze_book_structure` / `--book-plan` / `--book-plan-json`）・`@page` 柱の自動長体/省略（`-sorane-running-fit: shrink | ellipsis` / `text-overflow: ellipsis`）、JIS X 4061 準拠の日本語索引五十音自動グルーピング＆読み正規化（`あ`〜`わ`・`英数・記号` 自動 H3 見出し、`data-index-group="none"` で抑止可能）、視覚差分・赤字校正 PDF 出力（`src/diff.rs` / `--diff-against` / `--diff-pdf` / `--diff-json`）、OpenType `COLR` v0/v1 カラーフォント描画、および `PdfStandard::PdfX6`（ISO 15930-9:2020・PDF 2.0 + ICC v4.4 CMYK `OutputIntent` + `audit_pdfx6_bytes`）を実装（`commercial_publishing_v17.rs`）
- **`sorane-mark` P0–P2 パリティ（`float: snap-block`・`sorane:prepress` 伝播・EPUB 3.3 CSS 同期）**: `FloatValue::SnapBlock`（`float: snap-block` / `snap-block(...)` によるページ上下端 25% スナップゾーン配置および溢れ次頁送り）、`WebPubManifest` の `"sorane:prepress"`（`WebPubPrepress`、`bleed`/`marks` 厳格サニタイズ `@page` CSS 注入および `PrepressOptions`/`PdfOptions` デフォルト伝播）、EPUB 3.3 リフロー CSS の P0–P2 クラス対応（`ruby rtc`, `.sorane-nobr`, `.sorane-horizontal`, `.sorane-smallcaps`, `.sorane-dropcap`, `.sorane-equation*`, `.sorane-theorem*`, `.sorane-proof*`, `.sorane-qed`, `.sorane-epigraph*`, `table > caption`）、および端対端パリティ検証スイート（`sorane_mark_p0_p2_parity.rs`）を実装
- **`sorane-mark` v2 Canonical パリティ（縦組両側ルビ・`<details>`/6種コールアウト・ドロップキャップ/QED・EPUB 3.3 セマンティクス・`sorane-mark.toml` `[prepress]`）**: 縦組 `vertical-rl` での両側 `<ruby><rt>...</rt><rtc>...</rtc></ruby>` 対向側自動配置、縦組 `<details>` コールアウトクロームおよび 5 トーン（`note`/`tip`/`important`/`warning`/`caution`）既定アクセント色・背景色（横・縦共通）、段落先頭左フロート `.sorane-dropcap` の L 字回り込み配置（`::first-letter` 共通ヘルパー化）、ブロック兄弟の右フロート `.sorane-qed`（`BoxKind::Block` 昇格・最小幅 shrink-to-fit・`.sorane-proof`/`.sorane-proof-body` 末尾 float クリア）、EPUB 3.3 水平/縦組ベース CSS へのコールアウト・`.sorane-emphasis`/`.sorane-tcy`/`.sorane-warichu`/`.sorane-sidenote`/`.sorane-bibliography`/`.sorane-endnotes` 追加および XHTML5 `epub:type` 自動付与（`frontmatter`/`bodymatter`/`appendix`/`backmatter`/`epigraph`/`bibliography`/`toc`/`noteref`/`footnote`/`footnotes`、`#sorane-fn-`/`#sorane-en-` 対応）、ならびに `sorane-mark.toml` `[prepress]` セクションの `sorane-mark 1.4` 互換抽出・`WebPubManifest.prepress` 伝播を実装
