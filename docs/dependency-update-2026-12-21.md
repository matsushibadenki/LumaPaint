# 外部依存のstable更新（2026-12-21）

| 依存 | 更新前 → 採用版 | 根拠 |
|---|---|---|
| TypeScript・各OSのコンパイラ | 7.0.2 → 7.1.2 | [公式リリース](https://github.com/microsoft/TypeScript/releases/tag/v7.1.2) |
| Vite | 8.4.2 → 8.4.4 | [公式リリース](https://github.com/vitejs/vite/releases/tag/v8.4.4) |
| Rolldown・各OSのバインディング | 1.4.0 → 1.5.1 | [公式リリース](https://github.com/rolldown/rolldown/releases/tag/v1.5.1)、Viteの制約内 |
| @types/react | 19.3.3 → 19.3.4 | [公式npm](https://www.npmjs.com/package/@types/react/v/19.3.4) |
| 同梱Anime.js | 5.0.1 → 5.1.0 | [公式リリース](https://github.com/juliangarnier/anime/releases/tag/v5.1.0) |
| i_overlay | 9.3.0 → 9.4.0 | [公式crate](https://crates.io/crates/i_overlay/9.4.0) 同梱CHANGELOG。再利用バッファと浮動小数点輪郭に変更 |
| ZIP | 9.9.0 → 9.10.0 | [上流CHANGELOG](https://github.com/zip-rs/zip2/blob/v9.10.0/CHANGELOG.md)。生ファイル名APIとタイムスタンプ読み込み修正 |
| libc | 0.2.191 → 0.2.192 | [公式crate](https://crates.io/crates/libc/0.2.192) |
| Tokio | 1.54.2 → 1.55.0 | [公式リリース](https://github.com/tokio-rs/tokio/releases/tag/tokio-1.55.0)。fullからparking_lotが外れたが、本アプリから同機能への直接依存はない |
| Kurbo、zune-jpeg、pxfm | 0.13.1 → 0.13.2、0.5.15 → 0.5.17、0.2.1 → 0.2.2 | [Kurbo](https://crates.io/crates/kurbo/0.13.2)、[zune-jpeg](https://crates.io/crates/zune-jpeg/0.5.17)、[pxfm](https://crates.io/crates/pxfm/0.2.2)。各親の制約内 |

開始時の実ロックを基準に比較。提供されたAGENTS指示、作業差分、前回の更新報告、12月16日の最適化記録、roadmap、依存定義、CI・release手順を確認した。既存の最適化、性能資料、vendorパッチを保持。Tauri 2.13.1、wgpu 31.0.1、Rust側のDocument/State/Renderer所有、大容量フレームを転送しないIPC境界、英語・日本語・简体中文の構成を維持した。

[公式レジストリ監査](dependency-validation-2026-12-21/registry.json)（列は名称・前回上流版・今回上流版・出典）、[上流リリース](dependency-validation-2026-12-21/releases.json)、[全ロック差分](dependency-validation-2026-12-21/lock-delta.json)、[Cargo採用版のメタデータ](dependency-validation-2026-12-21/cargo-versions.json)。Cargoの採用32組は公式チェックサムと一致し、yankなし。npm/pnpmの84組は一致し、両ロックとCargoに新規pre-releaseはない。Cargoライセンス624件・npm 84件のメタデータを同期し、ZIP原本の一致を確認した。

Anime.jsは既存UMDのハッシュを照合し、npm公式配布物のSHA-512 SRIを再計算した上で、UMDのみを無改変で差し替えた。MIT原本は既存のものと同一。[配布メタデータ](dependency-validation-2026-12-21/anime-pack.json)。5.1の値・タイマー等の仕様変更に対して、現行player.jsの保持フレーム、シーク、クロック更新、再生・停止、完了、3言語を24/120 fpsの計6件で確認した。Rustソースの変更は同梱版を検査する既存テストの期待値のみ。[結果](dependency-validation-2026-12-21/anime-runtime.log)。

- 🔴 [Later] usvg/resvg 0.51.0は前回の6ファイルの独自修正競合とフィルター・フォントAPI移行が未解決。0.49を維持し、専用移行とSVG/PDF/文字・Metal回帰後に再検討。svg2pdf 0.13とそのpdf-writer 0.12.1を維持し、0.16への制約変更は行わない。
- 🔴 [Later] moxcms 0.9.3は前回の半透明Display P3基準超過のため保留。0.8.2を維持し、同一基準を満たす候補で再検討。Skia 0.159は上流がprerelease指定しているため採用しない。
- 🟢 [Done] [FreeType 2.15.0](https://freetype.org/)、[libpng 1.6.59](https://www.libpng.org/pub/png/libpng.html)は公式現行版。独自パッチを含むfreetype-sys、block、simplecssおよび同梱ネイティブの既存ソースを保持。Skia内部の依存は上流の制約に従う。
- 🟢 [Done] npm ci、frontend build、architecture、計測・色モード、文書配置・ペイン、3言語辞書17組、独立したpnpm frozen installを確認。[frontend](dependency-validation-2026-12-21/frontend.log)、[pnpm](dependency-validation-2026-12-21/pnpm.log)。
- 🟢 [Done] Rust fmtとClippy（workspace、全targets、警告をエラー扱い）、`cargo test --workspace --locked`を直列に完了。実行テスト1,388件成功・失敗0・ignored 101、文書8ターゲット成功。[ログ](dependency-validation-2026-12-21/workspace.log)。
- 🟢 [Done] i_overlay 9.4.0の公開コミットからMIT/Apache原本を取得し既存noticeとの同一性を確認。間接依存のnanoid 3.3.20は親の上流制約に従い、6.0.2を強制しない。[npmの確認結果](dependency-validation-2026-12-21/npm-final-outdated.json)。
- 🟢 [Done] Apple M4／Metalで共有テクスチャ5件、workspace合成4件、SVGアルファと重なり1件、テクスチャ効果1件が通過。凹ポリゴン選択とブラシ差分も本体GPUスイートで通過。PSDの半透明Display P3は16,384画素、平均0.23577880859375、最大9、アルファ最大1で前回と一致し基準内。Blocks runtime 1件成功。[Metalのログ](dependency-validation-2026-12-21/metal.log)、[P3のログ](dependency-validation-2026-12-21/photoshop_half_transparent_composite_is_checked_before_retaining_layers.log)。
- 🟠 [Next] 本体GPUスイート44件成功・既存2件失敗。交差PNG（1ストローク／6回重ね）は12月14日とバイト一致、DryBrushは同じ `material=false at 739,240: 255 vs 203`。既存のブラシ回帰として継続し、テスト閾値は維持。[GPUログ](dependency-validation-2026-12-21/gpu.log)。
- 🟢 [Done] 実Metal出力の[SVGグラデーション](dependency-validation-2026-12-21/shared-metal-svg-0-white.png)、[日本語グリフ](dependency-validation-2026-12-21/shared-metal-svg-3-white.png)、[交差ブラシ](dependency-validation-2026-12-21/crossing-six-passes.png)を目視確認した。

- 🟢 [Done] macOS debug appをビルドし、今回のバンドルを起動（実行ファイルSHA-256 `1fa5d00a001c8382d982dc5bf7184e0532c7a4bc90bb7617b0af769e41c22adc`）。署名付き配布物だけを一時CLI設定で除外した。[ビルドログ](dependency-validation-2026-12-21/tauri.log)。
- 🟢 [Done] 日本語GUI、A4の白いキャンバス、Apple M4／Metalの準備完了を確認。明示的にブラシを選択して描画し、Undo／Redoでストローク数が1→0→1となった。作成した確認用文書だけを保存せず閉じ、既存の復旧コピーは「後で」で保持した。[描画](dependency-validation-2026-12-21/gui-drawn.png)、[Undo](dependency-validation-2026-12-21/gui-undo.png)、[Redo](dependency-validation-2026-12-21/gui-redo.png)。
- ⭕️ [Pending] Windows/Linuxの実行、Release・署名付き配布、全GUIと全言語の目視、SVGのGUI読み込み、実ブラウザで書き出しAnime.jsを再生する表示検証、起動直後のツールショートカット比較は未検証。実アプリの遅延比較は引き続き後回し。
