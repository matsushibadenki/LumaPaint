# 定期性能・描画精度確認（2026-12-23）

## Problem

12/21の依存更新とOS更新後の現在版について、性能と描画精度を確認した。

## Root cause

今回、新たな性能・精度低下の原因を確定していない。profileにはマスクの行処理・dab濃度・距離・顔料・選択coverageが残る。追加の小さな修正を採用する根拠は得られなかった。

## Evidence

既存mask 24条件とscene 6条件をReleaseで実行。24mask JSONと30scene RGBAは12/16のhashに一致した。[集計](performance-2026-12-23/summary.json)、[出力比較](performance-2026-12-23/pixel-comparisons.json)、[profile](performance-2026-12-23/profile.txt)。

## Changed files

本報告・測定証跡・roadmap追記。

## Change

現状維持。12/2・12/9の最適化と既存の未コミット作業を保持し、新規runtime変更は追加していない。

## Why it should improve performance

今回は改善率を算出しない。測定から追加の局所改善を採用できる根拠が得られず、推測による修正を加えず終了した。

## 環境・データ・手順

開始HEAD f055320、42ファイルのtracked差分と既存untracked作業があった。提供AGENTS指示、最適化指示書全文、git差分、roadmap、12/16性能報告、12/21依存報告、既存benchmarkを確認。初期git statusとソースhashを保存し、終了前に一致を確認した。RustのDocument／State／Renderer所有、Tauri 2・wgpu、大容量データをRust/GPUへ保持するIPC境界、docking、英語・日本語・简体中文を維持する。

macOS 27.3 (26C62)、arm64。12/16の27.2.1とOSが異なるため、日付をまたぐ時間差をコードの改善率／回帰率に換算しない。rustcとバイナリ／ソースhashはmetadata。現在のCargo.lockでoffline lockedのRelease・default features・thin LTO・codegen-units=1を再ビルドした。

maskは512×256の白いpixel mask、直径32px・hardness 0.8・weight 1/16。small／medium／large／stressは1／16／128／600dab。x=240.5（1dab）、または120.5〜360.5を等間隔、y=128.25。plain／Graphite／texture=1と、選択なし／原点(144,32)・224×192・8px gray rampを組み合わせた24条件。各条件初回1＋warm10、5processで50warm点。

sceneは960×640を256×171 RGBAへ変換。32／600／4096／8192のimported SVG矩形、実イラストdocs/images/illust.svg、英語・日本語・简体中文＋mask／blurの6条件。5trial×初回1＋warm30で各150warm点。ユーザーの実制作文書や実機128pxブラシとは条件が異なるhost CPU microbenchmarkである。

medianは中央2点平均、p95/p99はnearest rank。maskの50点ではp99はmaximum。初回はwarm集計から除いた。fixture準備・clone・JSON／画素比較・stdoutは各呼出しタイマー外。CPU／RSS／命令数はそれらを含むmask process全体。metricsは別実行で、scene診断は5trial×初回1＋warm5。profileは別processのmask 100samplesを2秒・1ms間隔でsampleした。

自分のbuild／testを測定に重ねていない。他のsystem load・clock・熱は隔離していない。profile-run.csvは補助実行で、時間集計へ含めない。実機入力遅延・IPC待ち・GPU提示・物理表示を含む数値として扱わない。

## Before / After

新規変更前後の対比較はない。現在版baseline、単位ms。

| 処理・条件 | median | p95 | p99 | maximum |
|---|---:|---:|---:|---:|
| mask 1-plain-none | 0.315 | 0.325 | 0.327 | 0.327 |
| mask 1-plain-feather | 0.364 | 0.372 | 0.439 | 0.439 |
| mask 1-graphite-none | 0.325 | 1.559 | 6.553 | 6.553 |
| mask 1-graphite-feather | 0.393 | 1.311 | 1.901 | 1.901 |
| mask 1-textured-none | 0.324 | 0.970 | 1.210 | 1.210 |
| mask 1-textured-feather | 0.392 | 0.433 | 1.195 | 1.195 |
| mask 16-plain-none | 0.434 | 0.448 | 1.285 | 1.285 |
| mask 16-plain-feather | 0.555 | 0.575 | 0.616 | 0.616 |
| mask 16-graphite-none | 0.595 | 0.671 | 0.684 | 0.684 |
| mask 16-graphite-feather | 0.821 | 0.851 | 0.902 | 0.902 |
| mask 16-textured-none | 0.580 | 0.604 | 0.624 | 0.624 |
| mask 16-textured-feather | 0.808 | 0.819 | 0.843 | 0.843 |
| mask 128-plain-none | 0.715 | 0.743 | 0.814 | 0.814 |
| mask 128-plain-feather | 0.840 | 0.918 | 1.043 | 1.043 |
| mask 128-graphite-none | 1.984 | 2.011 | 2.175 | 2.175 |
| mask 128-graphite-feather | 2.389 | 2.426 | 2.479 | 2.479 |
| mask 128-textured-none | 1.859 | 1.945 | 2.020 | 2.020 |
| mask 128-textured-feather | 2.284 | 2.360 | 2.447 | 2.447 |
| mask 600-plain-none | 1.916 | 1.997 | 2.302 | 2.302 |
| mask 600-plain-feather | 2.046 | 2.215 | 2.343 | 2.343 |
| mask 600-graphite-none | 7.779 | 8.033 | 8.209 | 8.209 |
| mask 600-graphite-feather | 9.165 | 9.792 | 9.917 | 9.917 |
| mask 600-textured-none | 7.263 | 7.598 | 8.258 | 8.258 |
| mask 600-textured-feather | 8.542 | 8.929 | 14.291 | 14.291 |
| scene small | 0.386 | 0.770 | 0.910 | 0.960 |
| scene medium | 1.025 | 1.041 | 1.051 | 1.057 |
| scene large | 5.509 | 5.563 | 5.635 | 5.665 |
| scene stress | 10.869 | 11.218 | 12.345 | 15.373 |
| scene artwork | 1.810 | 1.967 | 2.034 | 2.096 |
| scene text_blur | 1.771 | 1.808 | 1.822 | 1.822 |

## CPU impact

mask processのretired instructions中央値13,472,695,416、user＋system中央値0.59秒。allocation回数・copy総bytes・lock wait・実機入力遅延・frame timeは未測定。

## GPU impact

GPU uploadとGPU frame timeは未測定。今回の成功範囲はCPU参照生成と後述の既存回帰。

## Memory impact

mask process maximum RSS中央値3,211,264 bytes。アプリ常駐量やVRAMとは別の値。sceneのparser cacheは別processの計測で、warm150/150 hit、warm miss／bypass／parse／admission／evictionは全て0。初回を含む30 miss、30 parse、30 admission、17 eviction。最大insertion retained chargeは66,180,992 bytesで、allocatorやRSSの直接測定値には換算しない。編集時のinvalidationは未測定。

## I/O impact

IPC・disk／network時間は未測定。比較ファイルの保存は独立した診断のタイマー外。

## Energy impact

電力・idle wakeupは未測定。命令数を消費電力の削減率へ換算しない。

## Correctness verification

24maskのlossless JSONと30sceneのRGBAは12/16の保存hashに全一致。各processの初回／warm出力も同一。scene生成前後のDocumentState JSONも不変。解像度・許容差を変更していない。

- core 513、thumbnails 11、paint_cache 13、vector IO 15の計552件成功。選択・マスク・描画と消去・Undo/Redo・SVG/PDF・多言語文字・保存再読込の該当回帰を確認。手動計測6件はignoredとして成功件数から除外した。
- core lib／既存benchmarkとrenderer libの警告禁止Clippy、architecture、frontend TypeScript、英語／日本語／简体中文の17辞書検査、差分空白検査が成功。
- 全workspace・Skia・明示GPU・GUI試験は今回未実行。12/21報告の既知brush GPU失敗2件を今回の成功件数へ含めない。macOS 27.3でのGPU・GUI受入れは今回の検証範囲外。

## Regression risk

今回は追加のproduction変更がない。合成maskとCPU参照画像以外の実文書・GPU・実機入力を一般化しない。包括的なGUI受入れと物理表示の精度・遅延はPending。

## Keep / Revert

現状維持。追加の局所変更を採用する根拠が不足していたため、既存の最適化・依存更新・資料を保持し、今回の結果を記録して終了した。

## 再実行コマンド

リポジトリrootで現在のソースを再ビルドし、別保存した実行ファイルのhashをmetadataへ記録。出力先は事前に作成する。mask／RGBA本体は作業用temp、比較hashをリポジトリへ保存した。

~~~sh
cargo build --release --offline --locked -p lumapaint-core --example bench_mask_selection
cargo build --release --offline --locked -p lumapaint-renderer --example bench_scene_reference
# maskを5process実行
env -u LUMAPAINT_RENDER_METRICS /usr/bin/time -l /path/to/mask 10
MASK_BENCH_OUTPUT=/path/to/masks LUMAPAINT_RENDER_METRICS=1 /path/to/mask 1
env -u LUMAPAINT_RENDER_METRICS /path/to/scene --samples 30 --runs 5
LUMAPAINT_BENCH_PIXELS=/path/to/pixels LUMAPAINT_RENDER_METRICS=1 /path/to/scene --samples 5 --runs 5
# mask 100を別processで実行し、その所有PIDをsample
sample PID 2 1 -file /path/to/profile.txt
cargo test --offline --locked -p lumapaint-core --lib
cargo test --offline --locked -p lumapaint-renderer --lib thumbnails::tests -- --test-threads=1
cargo test --offline --locked -p lumapaint-renderer --lib paint_cache::tests
cargo test --offline --locked -p lumapaint-renderer --test vector_io_roundtrip
cargo clippy --offline --locked -p lumapaint-core --lib --example bench_mask_selection -- -D warnings
cargo clippy --offline --locked -p lumapaint-renderer --lib -- -D warnings
python3 scripts/check-core-boundary.py
./node_modules/.bin/tsc --noEmit
node scripts/check-i18n.mjs
git diff --check
~~~
