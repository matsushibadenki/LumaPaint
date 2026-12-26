# 濃度0のマスク画素で指数計算と合成を省略（2026-12-09）

## Problem

ピクセルマスクのブラシ適用では、対象tileを含む矩形の画素を合成する。dabの外側や選択で完全に除外された画素も、density=0から指数関数・不透明度計算・gray blendを実行していた。

## Root cause

マスクの行展開・再構築と、画素の変更処理が同じループにあり、実際に描画濃度があるかを区別せず合成していた。density=0ならamountも0で、どのブレンドも元のgray値を保持する。

## Evidence

変更前ReleaseのCPU sampleでLayerMask::paint_brush_dabsとexpfを確認。small plainの別診断ではdensity計算約6μsに対し、適用全体は約0.61msだった。ソースで濃度0も指数計算する経路を確認してから候補を適用し、同条件で再計測。[全集計](performance-2026-12-09/summary.json)、[profile](performance-2026-12-09/profile.txt)、[mask比較](performance-2026-12-09/mask-comparisons.json)。

## Changed files

- crates/lumapaint-core/src/layer_mask_paint.rsに厳密な0判定の3行と、gray mask・反転・ブレンドの回帰テストを追加。
- 本報告・証跡・roadmap追記。既存benchmarkを使用した。

## Change

densityが厳密に0の画素は、その画素の指数関数と合成を省く。tile membership、文書・マスクの座標変換、行の再構築・run正規化・mask extent計算は既存経路を使用する。小さい正値を切り捨てる閾値や近似は導入していない。

## Why it should improve performance

ブラシが触れたtile内でも実際に濃度のある部分は限られる。出力へ寄与しないexp・opacity・gray合成と反転の往復を実行せず、元の画素を保持できる。新しいcache・buffer・保持stateは不要。

## 環境・条件・手順

開始HEADと全hashはmetadata。開始時に12/2のcore tiles最適化とbenchmark・報告、wgpu 31.0.1／lopdf 0.48／JSON等の移行が未コミットで存在した。その全状態をBeforeとしてビルドし、今回の3行だけを加えたAfterを別保存した。37ファイルの初期tracked差分と既存untrackedファイルを保持し、reset／stash／commitしていない。コード以外は末尾追記のroadmapと新しい本報告・証跡のみ。

最適化指示書全文、提供AGENTS指示、git差分、roadmap、12/2最適化報告、12/7依存移行報告、既存benchを確認。RustのDocument／State／Renderer所有、Tauri 2、wgpu描画、命令・状態主体のJS通信、大容量データのRust/GPU保持を維持する。GUI・docking・三言語UIの追加変更はない。

macOS 27.2.1 (26B131)、ARM64、rustc 1.99.1、Release・default features・thin LTO・codegen-units=1、offline locked・同一Cargo.lock。測定後にはcfg(test)だけを追加し、productionの3行は再編集していない。

既存bench_mask_selectionによる合成データ。512×256のwhite pixel maskに直径32px・硬さ0.8・weight=1/16のdabを適用。small=1、medium=16、large=128、stress=600。x=240.5（1dab）または120.5〜360.5を等間隔、y=128.25。plain、Graphite、texture=1の3tipと、clipなし／原点(144,32)・224×192・8pxのgray ramp選択の2条件、合計24条件。実機のドライブラシpresetや3600×3200・128px brushの操作とは条件が異なる。

各processで24条件、初回1＋warm10。Before／After交互5組、奇数組はAfter先行、各variant／条件50warm点。medianは中央2点平均、p95/p99はnearest rank（50点のp99はmaximum）。初回をwarmに混ぜない。mask clone・JSON比較・出力・stdoutは呼出しタイマー外。CPU／RSS／命令数はそれらも含むprocess全体。metrics、profileは独立実行。profile-run.csvはsample対象を生存させる補助実行で、速度比較へ混ぜない。自分のbuild／testsは交互計測中に実行していない。他のsystem load・clock・熱は隔離していない。

実データはリポジトリのdocs/images/illust.svgを含むscene参照生成で、英語・日本語・简体中文＋mask／blurとともに別途画素照合した。ユーザー制作の実文書や実機入力遅延は今回測定していない。

## Before / After

単位ms。各値はBefore → After。

| dab数・tip・clip | median | p95 | p99 | maximum | median差 |
|---|---:|---:|---:|---:|---:|
| 1-plain-none | 0.630 → 0.309 | 0.651 → 0.318 | 0.675 → 0.320 | 0.675 → 0.320 | -50.87% |
| 1-plain-feather | 0.679 → 0.358 | 0.708 → 0.364 | 0.709 → 0.370 | 0.709 → 0.370 | -47.32% |
| 1-graphite-none | 0.639 → 0.320 | 0.669 → 0.326 | 0.670 → 0.328 | 0.670 → 0.328 | -49.92% |
| 1-graphite-feather | 0.703 → 0.385 | 0.735 → 0.390 | 0.739 → 0.395 | 0.739 → 0.395 | -45.19% |
| 1-textured-none | 0.638 → 0.320 | 0.670 → 0.326 | 0.672 → 0.327 | 0.672 → 0.327 | -49.85% |
| 1-textured-feather | 0.702 → 0.386 | 0.732 → 0.389 | 0.733 → 0.389 | 0.733 → 0.389 | -45.05% |
| 16-plain-none | 0.730 → 0.427 | 0.761 → 0.440 | 0.784 → 0.443 | 0.784 → 0.443 | -41.52% |
| 16-plain-feather | 0.852 → 0.547 | 0.880 → 0.552 | 0.882 → 0.553 | 0.882 → 0.553 | -35.74% |
| 16-graphite-none | 0.889 → 0.587 | 0.924 → 0.592 | 0.926 → 0.595 | 0.926 → 0.595 | -33.99% |
| 16-graphite-feather | 1.117 → 0.812 | 1.150 → 0.818 | 1.164 → 0.822 | 1.164 → 0.822 | -27.27% |
| 16-textured-none | 0.872 → 0.572 | 0.906 → 0.579 | 0.909 → 0.604 | 0.909 → 0.604 | -34.44% |
| 16-textured-feather | 1.103 → 0.799 | 1.135 → 0.806 | 1.141 → 0.812 | 1.141 → 0.812 | -27.57% |
| 128-plain-none | 1.002 → 0.698 | 1.041 → 0.711 | 1.045 → 0.715 | 1.045 → 0.715 | -30.29% |
| 128-plain-feather | 1.128 → 0.819 | 1.161 → 0.826 | 1.168 → 0.830 | 1.168 → 0.830 | -27.45% |
| 128-graphite-none | 2.255 → 1.948 | 2.292 → 1.959 | 2.307 → 1.998 | 2.307 → 1.998 | -13.64% |
| 128-graphite-feather | 2.672 → 2.364 | 2.706 → 2.375 | 2.770 → 2.386 | 2.770 → 2.386 | -11.53% |
| 128-textured-none | 2.135 → 1.832 | 2.177 → 1.839 | 2.359 → 1.847 | 2.359 → 1.847 | -14.19% |
| 128-textured-feather | 2.553 → 2.250 | 2.634 → 2.259 | 2.762 → 2.265 | 2.762 → 2.265 | -11.85% |
| 600-plain-none | 2.204 → 1.873 | 2.230 → 1.892 | 2.471 → 1.895 | 2.471 → 1.895 | -15.04% |
| 600-plain-feather | 2.326 → 1.992 | 2.427 → 2.006 | 2.573 → 2.023 | 2.573 → 2.023 | -14.37% |
| 600-graphite-none | 7.998 → 7.638 | 8.273 → 7.691 | 8.335 → 7.917 | 8.335 → 7.917 | -4.50% |
| 600-graphite-feather | 9.310 → 9.025 | 9.397 → 9.054 | 16.546 → 9.070 | 16.546 → 9.070 | -3.06% |
| 600-textured-none | 7.433 → 7.125 | 7.506 → 7.148 | 7.521 → 7.173 | 7.521 → 7.173 | -4.15% |
| 600-textured-feather | 8.745 → 8.483 | 8.861 → 8.533 | 8.888 → 8.552 | 8.888 → 8.552 | -3.00% |

smallの中央値は約45〜51%短縮、medium約27〜41%、large約12〜30%、stress約3〜15%。絶対差は概ね0.3msで、大きなストロークほどdensity計算の比率が上がる。値はこの合成ワークロードの結果であり、アプリ入力遅延・frame time・tailの保証には換算しない。

## CPU impact

全24条件processのretired instructions中央値16,609,108,324 → 13,471,512,219（−18.89%）。user＋system中央値0.66 → 0.58秒（−12.12%、timeの丸めを含む）。選択・grain cacheを変更せず、画素合成の不要処理を削減。expの呼出し総数、allocation回数、copy総bytes、lock waitは未測定。

## GPU impact

GPU upload量とGPU frame timeは未測定。今回の対象はRust CPUでのmask編集で、GPU移行の既存作業は保持した。

## Memory impact

process maximum RSS中央値は両版とも3,522,560 bytes（3.359MiB）。アプリ常駐量・VRAMの値とは区別する。追加のbufferやcacheはない。cache hit／miss／invalidationを今回の改善率に含めない。

## I/O impact

ファイル・network・IPC呼出しを処理に追加していない。比較用JSON出力は診断タイマー外。アプリIPC時間は未測定。

## Energy impact

電力・idle wakeupは未測定。CPU命令数を消費電力削減率へ換算しない。

## Correctness verification

24条件のmask JSONがBefore／Afterでbyte一致し、12/2の保存hashとも全一致。各processの初回／warm出力も一致。gray maskの完全にclipされたdabについて、Normal／Clear／Dissolve／Multiply／Hueと反転の10組でmask全体が不変になる回帰を追加した。変換・run再構築は従来処理に通し、数値許容差を広げていない。

- core lib 513件成功、手動計測4件ignored。ブラシ、マスク編集、消去、変形、選択、Undo/Redo、保存形式の該当回帰を含む。
- renderer thumbnails 11件、paint_cache 13件、vector_io_roundtrip 15件成功。paint_cacheの手動計測2件ignored。合計552件成功。
- 実イラスト・英語／日本語／简体中文・mask／blur等を含む30sceneのRGBAは12/2の保存hashに全一致。変更後の画素回帰として実行し、速度改善率には使わない。
- core lib／既存benchmarkとrenderer libの警告禁止Clippy、対象fmt、architecture、frontend TypeScript、三言語17辞書検査、差分空白検査が成功。
- 全workspace・Skia・明示GPU・Tauri GUI試験は今回未実行。12/7報告の既知brush GPU比較失敗2件を今回の成功件数へ含めない。

## Regression risk

厳密なdensity=0だけを対象とする。通常のgray合成はamount=0で元の値を返し、Clearも元のu8値のままになる。反転を往復しても同じ整数値になる。正の微小濃度、変換、マスクextentとrun再構築は省略しない。

合成fixtureはブラシ形状外の0画素を多く含む。全面に濃度があるstrokeで同率の短縮を得られるとは限らない。実機の入力遅延、実制作文書、大きなmask・ドライブラシpreset、Windows/Linux、GPU・電力はPending。

## Keep / Revert

Keep。24条件のmedianが改善し、全5回のAfterの命令数が全5回のBeforeより少ない。process命令数約19%削減、RSS中央値同値、24maskと既存30sceneの厳密一致、552件の該当試験を確認。今回の3行と回帰追加だけを採用し、他の未コミット作業を保持して終了する。

## 再実行コマンド

リポジトリroot。BeforeとAfterを同じbenchmark・Cargo.lockで別保存。source.patchは今回のmask paint差分のみ。初期git statusと全既存ファイルのhashを記録し、報告追記前に保持を確認した。バイナリ・lossless比較用maskとRGBA本体は作業用temp、hashは証跡directoryに保存。

~~~sh
cargo build --release --offline --locked -p lumapaint-core --example bench_mask_selection
# 別保存したBefore／Afterを交互順に各5回
 env -u LUMAPAINT_RENDER_METRICS /usr/bin/time -l /path/to/variant 10
# 独立した診断。出力directoryは予め作成
MASK_BENCH_OUTPUT=/path/to/output LUMAPAINT_RENDER_METRICS=1 /path/to/variant 1
# variant 100を別processで実行し、所有するPIDをsample
sample PID 2 1 -file /path/to/profile.txt
cargo test --offline --locked -p lumapaint-core --lib
cargo test --offline --locked -p lumapaint-renderer --lib thumbnails::tests -- --test-threads=1
cargo test --offline --locked -p lumapaint-renderer --lib paint_cache::tests
cargo test --offline --locked -p lumapaint-renderer --test vector_io_roundtrip
cargo clippy --offline --locked -p lumapaint-core --lib --example bench_mask_selection -- -D warnings
cargo clippy --offline --locked -p lumapaint-renderer --lib -- -D warnings
cargo build --release --offline --locked -p lumapaint-renderer --example bench_scene_reference
LUMAPAINT_BENCH_PIXELS=/path/to/pixels LUMAPAINT_RENDER_METRICS=1 target/release/examples/bench_scene_reference --samples 5 --runs 5
rustfmt --edition 2021 --check crates/lumapaint-core/src/layer_mask_paint.rs
python3 scripts/check-core-boundary.py
./node_modules/.bin/tsc --noEmit
node scripts/check-i18n.mjs
git diff --check
~~~
