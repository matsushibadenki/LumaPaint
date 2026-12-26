# 定期性能・描画精度確認と現状維持（2026-12-16）

## Problem

12/2と12/9のマスク最適化後に、serde／JSON／Unicode／XML／polygon／color等の依存更新が入った。現在のソースをReleaseで再計測し、出力の正しさと次の局所改善の根拠を確認した。

## Root cause

今回新たに確定した原因はない。CPU sampleにはmaskの行処理、dab濃度・距離・顔料・選択coverage計算が残るが、追加の局所修正を採用できる根拠は得ていない。

## Evidence

既存のmask 24条件とscene 6条件を実行。24mask JSONと30scene RGBAが12/9のhashに一致。scene warmは150/150 cache hit、再解析0。[集計](performance-2026-12-16/summary.json)、[出力比較](performance-2026-12-16/pixel-comparisons.json)、[profile](performance-2026-12-16/profile.txt)。

## Changed files

本報告・証跡・roadmap追記のみ。

## Change

現状維持。12/2・12/9の最適化と他の未コミット作業を保持した。今回は新しいproduction変更を作らず、現在版のbaselineを記録する。

## Why it should improve performance

今回は採用変更がないため改善率を算出しない。推測による修正を積み重ねず、現在の性能と正しさを次の判断に使える形で残す。

## 環境・手順・データ

開始HEADはf055320、42ファイルのtracked差分と既存untrackedのbenchmark・性能／依存報告等があった。開始git statusと全既存ファイルhashを保存し、計測・検証後に一致を確認した。12/2・12/9のcore最適化、wgpu／PDF移行、最新依存更新、Anime.jsの作業を保持した。reset／stash／commitは実施していない。

毎回の最適化指示書全文、提供AGENTS指示、git差分、roadmap、12/9最適化報告、12/14依存報告と既存benchmarkを確認。Rust所有のDocument／State／Renderer、Tauri 2・wgpu、命令・状態主体のJS通信、大容量データのRust/GPU保持、docking・英語／日本語／简体中文の構成を確認した。

macOS 27.2.1 (26B131)、ARM64、rustc 1.99.1。現在のCargo.lockでoffline lockedのRelease・default features・thin LTO・codegen-units=1を再ビルド。バイナリhashとsource hashはmetadata。実機UIの入力・IPC・frame提示・物理表示を含まないhost CPU microbenchmarkである。

maskは512×256のwhite pixel maskへ直径32px、硬さ0.8、weight=1/16、y=128.25のdabを適用。small／medium／large／stressは1／16／128／600dab。1dabはx=240.5、複数は120.5〜360.5へ等間隔。plain・Graphite・texture=1にclipなし／原点(144,32)・224×192・8px gray rampのfeatherを組み合わせる。24条件。実機の4レイヤー・128px brushやUIドライブラシpresetの計測とは区別する。

sceneは960×640を256×171 RGBAへ変換。32／600／4096／8192のimported SVG矩形、リポジトリの実イラストdocs/images/illust.svg、英語・日本語・简体中文＋mask／blurの6条件。ユーザー制作の実文書は今回の入力に使っていない。

maskは5process×各条件初回1＋warm10で50warm点。sceneは各条件5trial×初回1＋warm30で150warm点。medianは中央2点平均、p95/p99はnearest rank。maskの50点ではp99がmaximumになる。初回をwarmに含めない。fixture構築・mask clone・JSON／画素比較・stdoutは呼出しタイマー外。CPU／RSS／命令数はそれらも含むmask process全体。metricsは独立実行、sceneは各5trial×初回1＋warm5。profileはmask 100samplesの別processで2秒・1ms間隔。profile-run.csvを速度集計に含めない。

自分のbuildとtestを計測に重ねていない。他のsystem load・clock・熱は隔離していない。過去日の結果とは依存・実行条件が異なるため、非同時比較を改善率／回帰率へ換算しない。tailを実機の最大入力遅延の保証に使わない。

## Before / After

新しい変更前後の対比較はない。以下は現在版baseline、単位ms。

| 処理・条件 | median | p95 | p99 | maximum |
|---|---:|---:|---:|---:|
| mask 1-plain-none | 0.315 | 1.099 | 1.399 | 1.399 |
| mask 1-plain-feather | 0.363 | 0.977 | 1.029 | 1.029 |
| mask 1-graphite-none | 0.325 | 0.621 | 0.661 | 0.661 |
| mask 1-graphite-feather | 0.389 | 0.669 | 0.676 | 0.676 |
| mask 1-textured-none | 0.320 | 0.497 | 0.499 | 0.499 |
| mask 1-textured-feather | 0.386 | 0.545 | 0.545 | 0.545 |
| mask 16-plain-none | 0.430 | 0.561 | 0.571 | 0.571 |
| mask 16-plain-feather | 0.554 | 0.670 | 0.760 | 0.760 |
| mask 16-graphite-none | 0.589 | 0.670 | 0.688 | 0.688 |
| mask 16-graphite-feather | 0.814 | 0.877 | 1.424 | 1.424 |
| mask 16-textured-none | 0.573 | 0.599 | 0.623 | 0.623 |
| mask 16-textured-feather | 0.800 | 0.816 | 0.840 | 0.840 |
| mask 128-plain-none | 0.707 | 0.753 | 0.756 | 0.756 |
| mask 128-plain-feather | 0.828 | 0.863 | 0.871 | 0.871 |
| mask 128-graphite-none | 1.961 | 2.011 | 2.039 | 2.039 |
| mask 128-graphite-feather | 2.372 | 2.435 | 2.480 | 2.480 |
| mask 128-textured-none | 1.836 | 1.889 | 2.148 | 2.148 |
| mask 128-textured-feather | 2.261 | 2.432 | 2.689 | 2.689 |
| mask 600-plain-none | 1.912 | 2.027 | 2.321 | 2.321 |
| mask 600-plain-feather | 2.041 | 2.113 | 2.135 | 2.135 |
| mask 600-graphite-none | 7.748 | 8.009 | 8.168 | 8.168 |
| mask 600-graphite-feather | 9.102 | 9.416 | 9.537 | 9.537 |
| mask 600-textured-none | 7.204 | 7.673 | 8.031 | 8.031 |
| mask 600-textured-feather | 8.560 | 8.958 | 9.607 | 9.607 |
| scene small | 0.343 | 0.379 | 0.789 | 0.825 |
| scene medium | 1.026 | 1.123 | 1.166 | 1.169 |
| scene large | 5.627 | 5.889 | 6.288 | 6.837 |
| scene stress | 11.287 | 13.417 | 14.703 | 22.362 |
| scene artwork | 1.961 | 2.180 | 2.547 | 2.649 |
| scene text_blur | 1.587 | 2.671 | 3.617 | 4.380 |

## CPU impact

mask processのretired instructions中央値13,473,186,755、user＋system中央値0.58秒。sampleでmask行処理、hypotf、deposition_mapped／relief、SelectionRaster::coverageを確認。allocation回数、copy総bytes、lock wait、入力遅延・frame timeは未測定。

## GPU impact

GPU frame time・upload量は未測定。今回はGPUの性能差を主張しない。

## Memory impact

mask process maximum RSS中央値3,522,560 bytes（3.359MiB）。アプリ常駐量・VRAMとは別の値。

別processのscene cache診断はwarm 150/150 hit、warm miss／bypass／parse／admission／evictionが全て0。初回を含めて30 miss／30 parse／30 admission、eviction 17。insertion時の最大retained chargeは66,180,992 bytes。これはparser cacheの見積りであり、mask processのRSSと混同しない。編集によるinvalidationはこのワークロードで測定していない。

## I/O impact

IPC・disk／network時間は未測定。mask／RGBAのファイル保存は独立した診断実行のタイマー外。

## Energy impact

消費電力・idle wakeupは未測定。命令数を電力へ換算しない。

## Correctness verification

24maskのlossless JSON、30sceneの全RGBAが12/9の保存hashに全一致。各processの初回／warmも同一。sceneでは生成前後DocumentState JSONの不変を確認した。解像度と数値許容差は既存値を使用。

- core lib 513件、renderer thumbnails 11件、paint_cache 13件、vector_io_roundtrip 15件、合計552件成功。マスク、選択、描画・消去、Undo/Redo、SVG/PDF・多言語文字、保存再読込等の該当回帰を確認。手動計測6件はignoredとして成功件数から除外。
- core lib／既存mask benchmarkとrenderer libの警告禁止Clippy、architecture、frontend TypeScript、英語／日本語／简体中文の17辞書検査、差分空白検査が成功。
- 全workspace・Skia・明示GPU・Tauri GUI試験は今回未実行。12/14報告の既知brush GPU失敗2件を今回の成功件数に含めない。

## Regression risk

今回は追加のproduction変更がない。ワークロードに含まれない実文書・操作・GPU／物理表示の正しさを一般化しない。現在の未コミット作業全体について、包括的なGUI受入れの成功を主張しない。

## Keep / Revert

現状維持。新規runtime変更は採用せず、既存作業と性能・精度の確認結果を残した。必要な顔料／濃度処理のprofileだけから推測で修正を追加しない。実機の128px brush・実文書・tail比較は引き続きPending。メモリ寿命の分解はLaterとして継続する。

## コマンドと再現

リポジトリrootで現在のソースを再ビルド。実行ファイルを別保存し、SHA-256をmetadataへ記録。比較用mask／RGBA本体は作業用temp、照合hashを証跡directoryに保存。実行中のソースhash一致を確認し、他のprocessや既存作業を停止・変更していない。

~~~sh
cargo build --release --offline --locked -p lumapaint-core --example bench_mask_selection
cargo build --release --offline --locked -p lumapaint-renderer --example bench_scene_reference
# maskは別保存した実行ファイルで5process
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
