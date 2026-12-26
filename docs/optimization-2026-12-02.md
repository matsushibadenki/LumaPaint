# 重なる画材ブラシの選択再判定を省略（2026-12-02）

## Problem

画材・テクスチャ付きのブラシをぼかし選択内で描くと、重なる全dabが同じ画素の選択濃度を繰り返し調べていた。描画済みの画素でもラスター選択の座標変換・coverage参照を行っていた。

## Root cause

共有のdab_density_on_tilesは高価な顔料計算の前に選択外を除外する。その判定が全dab・全画素にあり、同じstroke内ですでに選択内と分かった画素も再評価していた。

## Evidence

変更前Release baselineと独立した2秒・1ms間隔のCPU sampleでSelection::coverage／SelectionRaster::coverageを確認。600dabの診断では、graphite＋featherのブラシ適用約14msのうち約13msがdensity計算だった。変更後の交互順比較とマスクのlossless比較は[集計](performance-2026-12-02/summary.json)、[出力hash](performance-2026-12-02/mask-comparisons.json)、[CPU profile](performance-2026-12-02/profile.txt)に保存。

## Changed files

- crates/lumapaint-core/src/tiles.rsの共有CPUブラシ濃度計算を局所変更。既存の選択濃度回帰テストをGraphiteとWatercolorにも拡張。
- crates/lumapaint-core/examples/bench_mask_selection.rsに再実行可能なsmall／medium／large／stress計測を追加。
- 本報告、証跡、roadmap追記。

## Change

同じstrokeのdensityが正の画素は、すでに同じ選択の正のcoverageを通ったと分かる。その場合は次のdabの選択外判定を省略する。最初の寄与と選択外の画素は従来どおり判定し、ぼかし濃度は従来のstroke合成後に一度だけ適用する。densityの加算順序・顔料・距離計算・tile membershipは保持する。

## Why it should improve performance

既存の描画濃度を判断材料にし、重なるdabの選択参照を繰り返さずに済む。追加のcache配列・永続状態・同期・workerは不要。densityは呼出しごとに新しく作られるため、文書編集をまたぐ再利用やinvalidationは導入していない。

## 環境・条件・手順

開始HEADはc03ed7eaf01955f419b25dcdac3e40d8def87edb、開始git statusはclean。AGENTS指示、最適化指示書全文、git差分、roadmap、11/25報告、11/26サムネイル、11/30依存、12/1マスク濃度・SVG転送の計測記録と既存benchを確認した。既存の作業をreset／stash／commitしていない。

macOS 27.2.1 (26B131)、ARM64、rustc 1.99.1、Release・default features・thin LTO・codegen-units=1、offline locked・同一Cargo.lock。Before／Afterは別保存した実行ファイルで、SHA-256をmetadataに記録。測定後はcfg(test)内の比較条件のみ追加し、productionの処理は再編集していない。

対象はRustの共有CPUブラシ濃度計算で、ピクセル描画・マスク・消しゴムが使用する。Document／State／RendererのRust所有、Tauri 2・wgpu、命令・状態主体のJS通信、大容量データのRust/GPU保持、dockingと三言語UIを維持する。

このmask計測は合成データ。512×256の白いpixel maskへ直径32px、硬さ0.8、weight=1/16、y=128.25のstrokeを適用する。small=1、medium=16、large=128、stress=600dab。1dabはx=240.5、複数dabはx=120.5〜360.5を等間隔。plain、enabled Graphite、texture=1の3tipに、それぞれclipなしとfeatherの2条件、合計24条件。featherは224×192、原点(144,32)、8pxの0〜255ランプで、tile境界を横切る。texture=1の合成dabを使用し、UIのドライブラシpreset実測はPending。

12/1報告の3600×3200・4レイヤー・128pxブラシの実機結果とは条件が異なる。元QAファイルは今回の計測入力として利用できず、同じ文書での速度改善を主張しない。実データの回帰にはリポジトリのdocs/images/illust.svgを使う既存scene benchmarkを別実行し、多言語文字・mask／blurも照合した。

1processで24条件を順に実行し、各条件初回1＋warm10。Before／After交互5組、奇数組はAfter先行、各variant・条件50warm点。medianは中央2点平均、p95/p99はnearest rank（50点のp99はmaximum）。初回をwarmに混ぜない。maskのclone・JSON比較・出力・stdoutは呼出しタイマー外。process CPU／RSS／命令数にはこれらも含む。metricsとCPU sampleは別実行で、主比較から除外した。profile-run.csvはsample対象を生存させる補助実行で、比較集計には使わない。交互計測中に自分のbuild／testを実行していない。他のシステム負荷・clock・熱は隔離していない。

## Before / After

単位ms。各値はBefore → After。

| dab数・tip・clip | median | p95 | p99 | maximum | median差 |
|---|---:|---:|---:|---:|---:|
| 1-plain-none | 0.647 → 0.646 | 0.903 → 2.003 | 1.182 → 2.192 | 1.182 → 2.192 | -0.23% |
| 1-plain-feather | 0.693 → 0.689 | 1.072 → 0.857 | 1.421 → 0.885 | 1.421 → 0.885 | -0.50% |
| 1-graphite-none | 0.651 → 0.667 | 0.782 → 1.412 | 0.972 → 1.864 | 0.972 → 1.864 | +2.50% |
| 1-graphite-feather | 0.711 → 0.728 | 0.779 → 0.947 | 1.176 → 1.555 | 1.176 → 1.555 | +2.29% |
| 1-textured-none | 0.651 → 0.653 | 0.836 → 0.856 | 1.259 → 1.140 | 1.259 → 1.140 | +0.37% |
| 1-textured-feather | 0.714 → 0.717 | 0.960 → 0.774 | 1.320 → 1.620 | 1.320 → 1.620 | +0.54% |
| 16-plain-none | 0.745 → 0.747 | 0.886 → 2.807 | 1.184 → 8.167 | 1.184 → 8.167 | +0.26% |
| 16-plain-feather | 0.875 → 0.870 | 1.341 → 1.665 | 2.470 → 3.384 | 2.470 → 3.384 | -0.56% |
| 16-graphite-none | 0.922 → 0.901 | 1.604 → 1.273 | 3.064 → 3.492 | 3.064 → 3.492 | -2.23% |
| 16-graphite-feather | 1.198 → 1.129 | 2.149 → 1.241 | 2.475 → 1.705 | 2.475 → 1.705 | -5.72% |
| 16-textured-none | 0.915 → 0.881 | 1.707 → 1.032 | 2.806 → 1.199 | 2.806 → 1.199 | -3.70% |
| 16-textured-feather | 1.176 → 1.131 | 1.465 → 2.384 | 2.136 → 2.940 | 2.136 → 2.940 | -3.76% |
| 128-plain-none | 1.048 → 1.030 | 2.930 → 1.241 | 5.005 → 1.794 | 5.005 → 1.794 | -1.70% |
| 128-plain-feather | 1.155 → 1.144 | 1.703 → 1.427 | 2.137 → 2.822 | 2.137 → 2.822 | -0.89% |
| 128-graphite-none | 2.368 → 2.309 | 3.056 → 2.797 | 4.313 → 3.062 | 4.313 → 3.062 | -2.48% |
| 128-graphite-feather | 3.844 → 2.712 | 9.086 → 3.112 | 16.306 → 3.130 | 16.306 → 3.130 | -29.44% |
| 128-textured-none | 2.333 → 2.194 | 3.080 → 3.175 | 3.260 → 4.413 | 3.260 → 4.413 | -5.94% |
| 128-textured-feather | 3.688 → 2.606 | 4.645 → 3.205 | 5.022 → 3.376 | 5.022 → 3.376 | -29.34% |
| 600-plain-none | 2.270 → 2.228 | 3.157 → 3.092 | 3.338 → 3.545 | 3.338 → 3.545 | -1.87% |
| 600-plain-feather | 2.389 → 2.366 | 3.053 → 2.914 | 3.243 → 3.730 | 3.243 → 3.730 | -0.98% |
| 600-graphite-none | 8.478 → 8.213 | 10.168 → 9.180 | 15.408 → 11.704 | 15.408 → 11.704 | -3.12% |
| 600-graphite-feather | 15.081 → 9.627 | 19.567 → 10.925 | 21.649 → 14.300 | 21.649 → 14.300 | -36.17% |
| 600-textured-none | 8.357 → 7.718 | 10.797 → 17.850 | 11.368 → 19.702 | 11.368 → 19.702 | -7.65% |
| 600-textured-feather | 14.340 → 9.039 | 34.933 → 21.484 | 38.608 → 33.220 | 38.608 → 33.220 | -36.96% |

128／600dabのfeather＋graphite／texture条件では中央値が約29〜37%短縮した。stressのgraphiteは各5組のtrial中央値が全て改善側だった。時間のtailは環境変動を含み、実機入力遅延・最大遅延の保証へ外挿しない。

最初のsmallのgraphiteに約2〜3%の悪化が見られたため、同じ実行ファイルで交互5組×100warmのsmall確認を追加。全6条件の完全なcohort取得後、自分のprocessだけを終了して後続の大規模条件を省いた。部分processのCPU／RSSを資源比較には使わない。正しさは別の全24条件で確認した。下表は各variant・条件500点。

| small条件 | 確認median B→A | p95 | p99 | maximum |
|---|---:|---:|---:|---:|
| plain-none | 0.647 → 0.644 | 1.360 → 1.868 | 2.490 → 3.285 | 5.728 → 11.778 |
| plain-feather | 0.697 → 0.694 | 1.284 → 1.201 | 1.889 → 1.865 | 4.541 → 3.062 |
| graphite-none | 0.657 → 0.654 | 1.278 → 1.494 | 2.074 → 3.418 | 4.309 → 16.592 |
| graphite-feather | 0.722 → 0.716 | 1.916 → 0.978 | 2.571 → 1.777 | 5.612 → 4.561 |
| textured-none | 0.660 → 0.650 | 1.191 → 1.243 | 2.276 → 2.464 | 6.978 → 6.006 |
| textured-feather | 0.723 → 0.712 | 1.440 → 1.285 | 2.251 → 1.958 | 3.629 → 2.516 |

確認のsmall中央値差は約−0.3〜−1.5%で、初回の悪化傾向は再現しなかった。smallの高速化率は認定しない。無選択・plainの値も全て保存し、対象外条件の大きな改善は主張しない。

## CPU impact

全24条件のprocess retired instructions中央値20,071,820,106 → 16,623,358,809（−17.18%）。全5回のAfterが全5回のBeforeより少ない。user＋system中央値0.88 → 0.70秒（−20.45%、timeの丸めを含む）。選択の呼出し総数、allocation回数、copy総bytes、lock waitは未測定。

## GPU impact

GPU upload量・GPU frame timeは未測定。CPUの選択判定に限定した変更で、GPU shader・resourceの更新はない。

## Memory impact

process maximum RSS中央値は両方3,981,312 bytes（3.797MiB）。アプリ常駐量やVRAMに換算しない。追加の画素bufferやcacheを持たず、既存densityへの参照を使用。新しいcacheのhit/miss指標は導入していない。

## I/O impact

ファイル・network・IPCを処理に追加していない。比較用JSONの保存はタイマー外。アプリIPC時間は未測定。

## Energy impact

電力・idle wakeupは未測定。CPU命令数を消費電力の削減率へ換算しない。

## Correctness verification

24条件のmask JSONがBefore／Afterで全byte一致。各process内の初回／warmも一致した。既存のfloat density検査をGraphite／Watercolorへ拡張し、矩形・反転・小数座標・tile境界のgray selectionで、選択なしの累積strokeに選択濃度を一度適用した期待値と全画素が厳密一致した。

- core lib 512件成功、手動計測4件ignored。全体にはmask編集、ピクセル描画、消去、選択、Undo/Redo、保存形式等を含む。
- renderer thumbnails 11件、paint_cache 13件、vector_io_roundtrip 15件成功。paint_cacheの手動計測2件ignored。合計551件成功。SVG/PDF、多言語文字、mask・channel・fresh cacheとのRGBA一致などの該当回帰を確認。
- 実イラスト・多言語・mask／blurを含む既存scene benchmarkの30個のRGBAは10/28の保存hashと完全一致。scene計測は変更後のみで、速度改善率の根拠には使わない。
- core lib／新benchmarkとrenderer libの警告禁止Clippy、対象fmt、architecture check、frontend TypeScript、英語・日本語・简体中文の17辞書検査、差分空白検査が成功。
- 全workspace・Skia・明示GPU・Tauri GUI試験は今回未実行。11/30報告の既知brush GPU比較失敗2件を今回の成功件数へ含めない。

## Regression risk

正のdensityを選択内の証拠として使うため、同じ呼出し内で選択が不変であり、densityが初期値0から選択を通った寄与だけを加算することが前提。現行の借用APIと処理順がこの条件を満たす。矩形・反転・gray selection、混在texture、Graphite、距離依存Watercolorで厳密なdensity比較を行った。最初の寄与が0の画素では判定を再実行する。

実機での128pxマスク操作、ドライブラシpreset、多重レイヤーの応答、Windows/Linux、GPU出力・物理表示遅延・電力はPending。fixtureの時間をUI体感やアプリの最大遅延へ換算しない。

## Keep / Revert

Keep。128／600dabの対象条件で約29〜37%のmedian短縮、全24条件processの命令数約17%減少、24maskと既存30sceneの厳密一致を確認。smallの初回の揺れは追加比較で再現せず、追加cacheなしでRSS中央値も同値。選択濃度の適用順と精度を維持する局所変更として採用し、この1回の改善で終了する。

## 再実行コマンド

リポジトリroot。Before／Afterは同じbenchmark source・Cargo.lockで別保存した実行ファイル。適用hunkとテスト条件はsource.patch、環境とバイナリhashはmetadata、全生CSVと資源は同directoryに記録。PNG／mask本体は作業用tempに保存し、比較hashをリポジトリへ記録した。

~~~sh
cargo build --release --offline --locked -p lumapaint-core --example bench_mask_selection
# 別保存したBefore／Afterを交互順5組。初回を除く各条件10warm。
env -u LUMAPAINT_RENDER_METRICS /usr/bin/time -l /path/to/variant 10
# 独立した診断。出力directoryは予め作成。
MASK_BENCH_OUTPUT=/path/to/output LUMAPAINT_RENDER_METRICS=1 /path/to/variant 1
# variant 100を別processで実行し、その所有PIDをsample。
sample PID 2 1 -file /path/to/profile.txt
cargo test --offline --locked -p lumapaint-core --lib
cargo test --offline --locked -p lumapaint-renderer --lib thumbnails::tests -- --test-threads=1
cargo test --offline --locked -p lumapaint-renderer --lib paint_cache::tests
cargo test --offline --locked -p lumapaint-renderer --test vector_io_roundtrip
cargo clippy --offline --locked -p lumapaint-core --lib --example bench_mask_selection -- -D warnings
cargo clippy --offline --locked -p lumapaint-renderer --lib -- -D warnings
cargo build --release --offline --locked -p lumapaint-renderer --example bench_scene_reference
LUMAPAINT_BENCH_PIXELS=/path/to/pixels LUMAPAINT_RENDER_METRICS=1 target/release/examples/bench_scene_reference --samples 5 --runs 5
rustfmt --edition 2021 --check crates/lumapaint-core/src/tiles.rs crates/lumapaint-core/examples/bench_mask_selection.rs
python3 scripts/check-core-boundary.py
./node_modules/.bin/tsc --noEmit
node scripts/check-i18n.mjs
git diff --check
~~~

small確認は各variantを100samplesで開始し、dabs=1の6条件×101行（初回を含む）が全て得られた時点で所有する子processを終了した。5組の全cohortをsmall-*.csvへ保存。途中打切りのprocess結果をフル24条件の資源表に混ぜていない。
