# Rust rewrite 検証記録

2026-11-29 更新。[実装計画](PLAN.md)の実施結果と未検証範囲を記録する。段階全体の判定には[受け入れ条件](ACCEPTANCE.md)を適用する。

## 機能別計画の追加検証（2026-11-29）

- **セッション**。隔離 Sway の独立3出力で CPU 準備予算を下げ、切替の拒否、3出力の画素と保存済み割当の維持、予算を戻した後の切替を確認した。ダミー Wayland を使った停止時の測定では、保存割当3件の制御スレッドが毎秒6 msだった。[準備予算](../plan/session/perf/preparation-budget.md) · [制御スレッド](../plan/session/perf/playback-state.md)
- **出力の復帰と競合**。隔離 Sway の3出力で、停止した独立出力と部分切断した span は同名復帰後も停止を維持し、稼働中だった独立出力は再生を再開した。独立出力の結合中に1出力を停止し、切替候補を回収して残り2出力を維持した。span の分割中に span を停止すると全出力が止まった。設定予約の待機中にも停止でき、3条件とも旧割当を保持したまま対象に停止を保存した。描画を新しい span へ引き渡した後は、保存待ちに1出力への停止を受け付け、span 全体を停止した。設定ファイルの置換を一度失敗させると `save_failed` を返し、停止を維持したまま `RetrySave` で保存できた。[回帰試験](../../tests/rewrite/test_daemon_reassignment.py) · [試験結果](../../.cache/rewrite/plan-completion/reassignment-stop-green.log) · [保存再試行の結果](../../.cache/rewrite/plan-completion/reassignment-stop-retry.log)
- **独立ウィンドウと提示頻度**。無音のウィンドウでは、受領したフレームと現在の実効ゲインを同じ基準で比較するよう修正した。隔離 niri／Xwayland で初回表示と分指定での切替・回収が通過した。RTX 4070 の仮想1080p出力3つでは、1・15・30・60 FPS 設定の提示頻度を独立と span で測定した。[ウィンドウの測定](../plan/output/perf/window-playlist-timing.md) · [提示頻度](../plan/output/perf/frame-cadence.md#153060-fps-の測定)
- **Scene とメディア**。更新した Scene ライブラリと CLI で、タイムライン、Puppet、カメラ、Effect の通常 CLI 試験10件が通過した。CEF の現行プロトコルに合わせた13件の試験が通過した。有音ページでは、一時停止中に JavaScript と Web Audio の時計が進むことを CEF 158 で再現した。600秒の録音キュー比較では p95 が40から10 msになった。[Scene の試験](../../tests/rewrite/test_scene_shader_timeline.py) · [Web の残作業](../plan/web/TODO.md) · [録音キュー](../plan/audio/perf/capture-backlog.md)
- **GUI**。隔離 Sway の3出力で本番再生を維持しながら別の Scene をプレビューした。ペインを拡幅すると画像の表示幅が304から457画素に変わった。GUI を閉じるとプレビューだけが消え、本番3セッションと保存済み割当を維持した。並行して開始した撮影は GUI 終了後に保存された。[プレビューの検証範囲](../plan/gui-preview/TODO.md)
- **試験構成**。Scene のみの CMake 構成では、サーフェスを作らない framebuffer 試験を定義する側で GLM と GLEW のリンクターゲットを解決した。隔離 Mesa で framebuffer の限定試験が通過した。[CMake の試験定義](../../native/scene-native/tests.cmake)
- **最終 Nix 配布物**。x86_64 の `nix build .#default` は Cargo 試験298件とインストール後チェックを通過した。試験用の `HOME` を作成し、有効になった `-b` の代わりに未対応の17出力 span で拒否を検証した。切断通知とロック解放は期限付きで待つ。インストール後の CLI ではローダー用の環境変数を解除して Scene の SONAME、libmpv と CEF ホストの解決、起動ランチャーを確認した。隔離 Sway で再割当12件、Scene・Video・Web の撮影、報告動画の4K PNG／JPEG 撮影が通過した。隔離 niri／Xwayland の独立ウィンドウは1分指定で60.332秒後に切り替わり、閉じるとセッションを回収した。配布 GUI のプレビューは拡幅に追従し、GUI 終了後も本番3セッションと撮影は継続した。[ビルド](../../.cache/rewrite/plan-completion/nix-canonical-final.log) · [依存関係](../../.cache/rewrite/plan-completion/nix-final-elf-check.log) · [隔離環境での動作試験](../../.cache/rewrite/plan-completion/nix-final-package-e2e.log)

物理画面と音響機器を使う試験、Windows 原版との照合、未入手の報告作品や配布物を使う試験は今回スキップした。[機能別計画](../plan/README.md)

## P2 — リリース前の追加検証（2026-11-28）

- **Web 撮影と回収**。RTX 4070／隔離 Sway の通常 CLI で Web の 0 ms 撮影を反復すると、上下の検査点が両方白になる試行が32回中4回あった。修正版 CEF ホストを組み込んだ CLI では、RTX 4070 で48回、llvmpipe で16回の全検査点が一致した。実 CEF の関連19試験で、正常終了、親異常終了、応答停止、リサイズ中の回収、初期プロパティと再読込を確認した。回収試験の CPU 予算期待値には画像・プロファイル・PCM の共有領域を含めた。[修正前](../../.cache/rewrite/p2-release-followup/web-red.log) · [修正後](../../.cache/rewrite/p2-release-followup/web-matched.log) · [回収試験](../../.cache/rewrite/p2-release-followup/cef-candidate-protocol.log)
- **Nix 配置と Video**。既存の Nix ビルド `56b403e` で、報告素材 `3314492008` の 0 ms PNG と 900 ms JPEG を 3840×2160 で保存し、元動画との上下方向と設定状態を確認した。既存の CEF 158.0.6 Nix ホストは ELF の直接依存で `libcef.so` が `libc.so.6` より前にあり、ICU・locale を使って起動・終了した。報告素材 `3005368270`、今回の修正を含む最終 Nix ビルド、#628 の Arch／Mint 配布実行物は未確認。[実素材の撮影](../../.cache/rewrite/p2-release-followup/nix-reported-video.log) · [Nix ホストの起動](../../.cache/rewrite/p2-release-followup/cef-chromium-clean.log)
- **音声入力と MPRIS**。隔離 PulseAudio の44.1 kHz・ステレオ u8 で録音用に交渉した値は 882／66,150 bytes（10／750 ms）。約59秒の callback 時点の読み取り可能量は中央値・p95・最大とも882 bytesで、音声に応じた Scene の画素変化を確認した。隔離 D-Bus では、存在しないソケットを明示しても利用不可を一度報告し描画を継続した。実 mpv の曲変更・一時停止・再開・終了を SceneScript が反映し、位置問い合わせは約2.001秒間隔だった。12秒間のフレーム提出間隔 p95 はバス不在34.63 ms、mpv 接続時34.65 ms。[録音入力](../../.cache/rewrite/p2-audio-followup/pulse-current-check/summary.json) · [MPRIS](../../.cache/rewrite/p2-audio-followup/scene-4/summary.json)
- **プレイリストと出力**。隔離 Sway の3出力で独立と span の秒指定による実切替を画素で確認した。部分切断時に `--status` が出力ごとの接続・表示状態を返すよう修正した。残る2出力では切替が続き、部分復帰で既存セッションに合流した。全切断ではセッションを回収し、同名復帰では保存済み割当の先頭項目から再生した。模擬 Wayland v3 の名前解決は通過した。分指定の独立ウィンドウ試験は、隔離 Sway と隔離 niri の両方で初回表示の成功応答を受け取る前に24秒で打ち切った。[仮想出力の切断・復帰](../../.cache/rewrite/p2-release-followup/span-status-green-recheck.log) · [独立ウィンドウ](../../.cache/rewrite/p2-release-followup/niri-window.log)
- **稼働中の独立↔span 再割当**。隔離 Sway／llvmpipe の3出力で通常 CLI と Scene 壁紙を使い、準備失敗時に旧画素・セッション・保存済み割当を維持することを両方向で確認した。成功時は各出力で中間色の間も旧割当が保存され、フェード完了後に新しい割当が保存された。1出力だけを独立させたときは、残る2出力で元の span の画素とセッションを維持し、その後3出力を再統合できた。複数の `--screen-root` は引数順に個別要求として完了する。この時点で競合時の停止は `request_conflict` を返していた。修正後の結果は[追加検証](#機能別計画の追加検証2026-11-29)に記す。[隔離 Sway の結果](../../.cache/rewrite/p2-reassignment/e2e-reviewed.log)
- **GPU 予算**。通常 CLI で Scene 再生中に使用中 GPU 予算の上限を1 byteへ下げると、次の Scene の準備が失敗し、旧壁紙の画素と表示・保存済みの割当を維持した。上限を1 GiBへ戻すと同じ Scene への切替が成功した。[予算変更の結果](../../.cache/rewrite/p2-release-followup/budget-current-recheck.log)
- **Web の提示頻度**。RTX 4070／隔離 Sway の1080p・60 Hz単画面で、動く Canvas を各8秒観測した。設定1・15・24・30 FPSの実提示は1.00・14.87・23.87・29.75 FPSだった。修正版 CEF ホストでの追試は59 FPS設定で57.50・57.87 FPS、60 FPS設定で58.87 FPSだった。追試前には59 FPS設定で46.00 FPSの試行もあり、必須構成でのばらつきは未判定。[設定別の結果](../../.cache/rewrite/p2-release-followup/web-fps/summary.json) · [追試](../../.cache/rewrite/p2-release-followup/web-fps-matched/summary.json)
- **Scene の10分連続再生**。RTX 4070／隔離 Sway の1080p単画面で、Workshop `3299228616` を30 FPS指定で600秒観測した。実提示は27.87 FPSで、50 msを超えた提示間隔は369件（2.21%）。プロセスの PSS は343.54から389.83 MiBに増え、後半の GPU FB は340〜398 MBだった。停止後にデーモンの消滅を確認した。3画面の物理提示、30 FPS時の提示間隔の合否、PSS 増加の要因は引き続き確認対象とする。[連続再生の結果](../../.cache/rewrite/p2-release-followup/soak-gpu-rerun/summary.json)

## 動的 Text — 時計の字形更新（2026-11-26）

Workshop 3299228616（#731）の元のパッケージと既定プロパティを使用。headless Sway（親出力に 640×360 を指定）上の niri の winit 出力で通常 CLI を 60 FPS 指定、RTX 4070／NVIDIA 595.112.07 で起動した。C++ のマスク再生成に計器を追加し、初期化から記録した後、起動済みセッションを 70 秒間観測した。観測窓の Text 描画呼び出しは時計・日付合わせて 4,270 回。設定 FPS は実測提示レートを表さない。

| 区間 | マスク生成 | マスク転送量 | 再生成のスレッド CPU 時間（合計） | 転送前後の GPU タイムスタンプ差（合計） |
| --- | ---: | ---: | ---: | ---: |
| 初期化（作品の全 Text） | 60 回 | 463,818 B | 15.758 ms | 0.420 ms |
| 初回のスクリプト反映（時計・日付） | 2 回 | 13,966 B | 0.554 ms | 0.007 ms |
| 起動後 70 秒（04:48 → 04:49 → 04:50） | 2 回 | 3,740 B | 0.358 ms | 0.009 ms |

転送量は単一チャネル 8 bit の `glTexImage2D` に渡した幅×高さ。頂点更新・物理バスの転送量は含まない。CPU は字形生成から頂点更新までの計装付き処理、GPU はテクスチャ更新を挟むクエリを後続の描画で非同期回収した値。いずれも起動時間やフレーム時間全体の短縮量ではない。単一環境・既定表示で各区間を 1 回測定し、再測定後に作品の project.json と scene.pkg の SHA-256 が予備計測前の記録（`source.sha`）と一致することを確認した。測定ホストの `.cache/rewrite/dynamic-clock-text/` に計装ソース、実作品のログ（`actual-gpu.log`）、集計手順（`analyze_headless.py`）、合成試験の記録（`synthetic/`）を保存した。[実装](../../src/WallpaperEngine/Render/Objects/CText.cpp) · [次の比較条件](../plan/text/perf/defer-first-mask.md)

同じ GPU の headless Sway 上の niri で、親付き Text の fixture を使い、通常 CLI を 30 FPS 指定で再生した。各条件の起動後約 7 秒間を 1 回ずつ観測した。固定文字列、同じ文字列を返すスクリプト、親の位置だけを動かす場合、色だけを変更した場合のマスク再生成は、いずれも 0 回・0 B。後二者は描画時の変換行列と色が実際に変わったことも確認した。秒ごとに `F` と `FF` を交互に返す場合は 7 回・計 2,560 B、再生成 1 回の中央値はスレッド CPU 46.704 µs、転送前後の GPU タイムスタンプ差 3.072 µs。各条件で Text の描画呼び出しは 2,787〜2,974 回だった。提示数・フレーム時間は計測していない。[元の fixture](../../tests/rewrite/fixtures/parented-text)

## P3・P4 — Scene 経路の選定（2026-11-26）

リビジョン `a21bf68` の debug ビルドを使った。[機能別の採用範囲](../plan/README.md#p3p4-の経路選定)を判断するため、CPU 評価、描画経路間の画素、通常 CLI での表示を確認した。

- **入力・評価**　Rust のタイムライン15件、TEX フレーム選択4件、Particle・初期化23件、Puppet 6件が通過した。Bloom の生成定義と C++ 描画計画の比較2件も通過した。古いローカルの native ライブラリでは v23 パケットの試験が失敗し、同リビジョンから再ビルドしたライブラリで再確認した。[評価試験](../../crates/scene/tests)・[Bloom のパケット試験](../../crates/scene/tests/evaluation_mesh_packet.rs)
- **描画**　隔離した niri と RTX 4070（NVIDIA EGL）で、親付き Text と Image 上の半透明 Text、Effect のシーン FBO 出力、Image と一回発生 Particle の混在、Effect 後の Puppet 変形、レイヤー未指定時の既定クリップの5試験が通過した。各試験は RustScene と C++ 描画の 160×96 RGBA8 を比較した。Text と Effect の2試験は headless Sway／llvmpipe でも通過した。[経路間の比較試験](../../crates/app/src/render/scene_backend.rs)
- **通常 CLI**　隔離 niri で、再生中の SceneScript プロパティ変更が同じセッションの表示に反映され、不正値を拒否した後も表示を維持する試験が通過した。初回は EGL ローダー未指定のビルドで読込に失敗し、[開発環境の手順](../DEVELOPMENT.md)で再ビルドして確認した。未加工の Workshop 作品 `3299228616` も、既定プロパティ・無音・stretch・0 ms で 160×96 の PNG を保存できた。C++ Scene の呼び出しを禁止した対照では `lwe_scene_plan_create_with_packages_v1` で停止し、この作品が C++ 描画計画を使うことを確認した。原版の時計表示との一致は未判定。[再生中更新の試験](../../crates/app/tests/scene_backend.rs)

**固定 Image＋Text の経路間比較。** `authored-size` の中央に置いた 64×36 の Image に、`parented-text` の埋め込みフォントの「F」を16ポイント・不透明度0.5・色 `0.2 1 0.4 1` で中央に合成した。素材は測定ホストの `.cache/rewrite/p4-text-extended/mixed` を複製した。差はプロジェクトの `general.supportsaudioprocessing` 宣言のみとし、実際の音声解析は両方で無効にした。C++ 呼び出しを禁止した対照で、宣言 false は直接描画で撮影成功、true は C++ 描画計画を呼ぶことを確かめた。[Image fixture](../../tests/rewrite/fixtures/authored-size)・[フォント fixture](../../tests/rewrite/fixtures/parented-text)

RTX 4070（NVIDIA 595.112.07）・隔離 niri の同一デーモンで、通常 CLI の 160×96・0 ms PNG 撮影を交互に行い、各組の実行順を反転した。各経路2回の予備実行後に20回ずつ測定し、CLI 起動から保存・終了までの中央値／p95 は RustScene が 249.9／264.0 ms、Rust 評価＋C++ 描画が 252.0／267.1 ms。全 PNG がバイト一致し、20組中12組で RustScene が短かった。この固定素材の撮影時間には明確な差を確認できず、この撮影試験は動的 Text の更新負荷を対象としていない。準備・読戻し・PNG 保存を含む経過時間であり、定常再生時の CPU／GPU 時間、3画面・切替中の性能は未測定。測定ホストの各試行値は `.cache/rewrite/scene-routing-a21bf68/timing.log` に保存した。

## P4 — 描画実装の統合（2026-11-25）

Linux x86_64 のヘッドレス Sway と Mesa llvmpipe で、描画関連の単体試験50件、Wayland・EGL の描画試験20件、親のタイムラインで子 Image を動かす CLI 撮影試験1件が成功した。描画試験では、Image ごとのテクスチャ、シェーダーコンボ、シーン FBO、Text、Particle と Image の混在、Puppet の Effect と既定クリップを確認した。C++ との実行時比較と保存済みの参照画像で RGBA8 を照合した。統合後の実 GPU・実作品での検証は残る。

以下の 11 月 19〜23 日の描画記録は、統合前の各実装で実施した比較結果を示す。

## P4 — シェーダーコンボの整数デフォルト（2026-11-23）

Rust の Image 経路で `[COMBO]` の整数デフォルトを読み取る。明示指定、使用するステージのデフォルト、対になるステージのデフォルトの順に適用する。C++ Scene のコンボ処理では `requires` の依存判定が未実装なので、Rust 経路も現行 C++ と同じ選択を行う。

Linux VM のヘッドレス Sway／Mesa 26.1.8 で、未定義の依存名を持つコンボのデフォルトと、Material の明示指定による上書きを確認した。両方で160×96の RGBA8 が C++ Scene と全画素一致した。**未検証** — 原版での依存判定、実 GPU と実作品。GLSL の `#require` によるモジュール展開は別の残件。

## P4 — Image ごとのテクスチャ指定（2026-11-23）

`instance.textures` と `instance.usertextures` を、その Image の最初の基底 Material パスに適用する。同じ種類・スロットに Material の指定があればそちらを優先し、通常テクスチャとユーザーテクスチャが同じスロットにある場合はユーザーテクスチャを描画に使う。

同じモデルの2枚で、通常テクスチャの競合と、ユーザーテクスチャによる切り替えを確認した。ヘッドレス Sway と Mesa 26.1.8 で 160×96 の RGBA8 が C++ Scene と全画素一致した。**未検証** — 実 GPU と実作品。

## P4 — 基本 Particle の描画（2026-11-23）

単一 Material パスと距離0の `boxrandom` による一回発生の sprite を Rust へ移した。対象シェーダーはテクスチャを参照しないもの。Linux VM の撮影で、発生前、最初の正の時間差での発生、ステップを100 msに制限した寿命経過、寿命切れの4フレームが C++ Scene と全画素一致した。テクスチャ、連続発生、operator、子 Particle の描画移行と、実 GPU・実作品での検証は残る。

## P4 — 複数 Image と埋め込み Text（2026-11-23）

Linux aarch64 VM のヘッドレス Sway と Mesa 26.1.8 で、複数 Image の依存順による合成、多段階層の変換と可視性、時刻の巻き戻し、Effect の切替・コピー、親付き・Image 上の半透明の埋め込み Text を検証した。比較対象の各 160×96 の RGBA8 が C++ Scene と一致し、legacy Scene 準備は0回、停止後の CPU／GPU 予算は0だった。

48×48 の Image に 2×1.5 の拡縮と90度回転を設定し、キャンバス端で切れる形で半透明 Text を重ねると、15,360画素中64画素が C++ Scene と異なり、最大チャンネル差は14だった。キャンバスを C++ Scene ABI と同じ `GL_REPEAT` に揃えると、48×48 とキャンバス内に収まる32×32 の両方で RGBA8 が全画素一致した。この組合せは実 GPU では未検証。

## P4 — 単一 Image の表示切替（2026-11-23）

単一の静的 Image で、条件式のない真偽値プロパティを Image の `visible` に接続した。既存の描画回帰試験に、プロパティの初期値が偽なら背景色だけになり、同一セッションで表示・非表示を切り替えられるケースを追加した。

対象テストは当初 macOS で依存のビルドに阻まれた。Linux VM での表示切替は確認済み。起動時の Image 表示プロパティ指定と、この切替の C++ Scene との RGBA8 一致は未検証。

## P4 — Particle の比較基準（2026-11-20）

`tests/abi/fixtures/particle` に `authored-size` の TEX を加え、旧製品の通常 CLI で固定の粒子1個を撮影した。160×96 の RGBA8 は 0 ms が背景、250 ms が白い粒子、1500 ms が消滅後の背景だった。RTX 4070 と llvmpipe の基準を保存した。この基準の採取時点では、C++ Scene 禁止下でシーン計画が失敗した。[比較素材と結果](../../.cache/rewrite/p4-particle-rust/)

## P4 — Text のフォント・合成・不透明度（2026-11-20）

C++ Scene の生成・計画・描画を禁止し、埋め込みフォントの Text 1件、`parented-text` の回転・非一様スケール、Image 上に半透明色の Text を重ねるケースを Rust で描画した。単独の alpha トラックが 0.25・0.5・0.75 を取る各描画と巻き戻しも照合した。同期 C++ 描画と 160×96 RGBA8 が RTX 4070 と llvmpipe の各環境で全画素一致した。通常 CLI の PNG では親付き素材の輪郭の alpha が 255 になるため、GPU 回帰試験は同期 C++ の RGBA を使う。[単独 Text とログ](../../.cache/rewrite/p4-text-baseline/) · [親付き・Image との合成](../../.cache/rewrite/p4-text-extended/) · [alpha の比較](../../.cache/rewrite/p4-text-alpha/)

既存の固定 Fontconfig 設定を使い、`systemfont_arial` と埋め込みフォントが同じ F を描く通常 CLI の試験を両環境で確認した。TTC の face index と日本語グリフは Rust の単体試験で検証した。配置指定と文字列・フォントサイズ・色の動的変更は Rust 描画への移行が残る。

## P4 — Effect 合成後の Puppet 描画（2026-11-20）

`puppet-effects` を使い、Material と Effect を四角形へ合成し、最後のパスで共通評価器が更新したメッシュに描いた。Effect の有無、複数 animation layer の合成と非表示の layer、非ループ clip の開始・終了・巻き戻しを試験した。C++ Scene の生成・計画・描画を禁止した Rust 描画と、共通評価器を使う従来 C++ 描画で、RTX 4070 と llvmpipe の各基準の 160×96 RGBA8 が全画素一致した。プロパティ・スクリプト付きの animation layer とイベント付き clip は Rust 描画への移行が残る。[比較素材と結果](../../.cache/rewrite/p4-puppet-rust/)

11 月 23 日の Linux VM では、2レイヤー合成、非表示レイヤー、左右反転 Effect の開始時と500 ms更新後も C++ Scene と全画素一致した。CPU 試験ではループ境界と逆再生を確認した。アニメーションレイヤーを指定しない場合、時刻0と250 msで先頭クリップの姿勢を C++ Scene と比較する回帰試験がある。実 GPU での長時間運転と実作品での検証は残る。

## P4 — Image の色・明るさ・不透明度（2026-11-20）

`authored-size` のシェーダーに Image の色、明るさ、alpha の uniform を加え、単独 alpha トラックを同じセッションで 0・500・1500 ms と巻き戻し後に描いた。C++ Scene を禁止した Rust 描画で、対応する C++ 定数状態の RGBA8 と RTX 4070、llvmpipe の両環境で全画素一致した。[比較素材と結果](../../.cache/rewrite/p4-image-style/)

## P4 — Image の配置とサイズ（2026-11-20）

`authored-size` で、作者サイズを保った `topleft` の回転・非一様スケールと、サイズ省略時に TEX の寸法を使う `bottomright` を確認した。シーン FBO の端を従来経路と同じ反復サンプリングに揃え、C++ Scene を禁止した Rust 描画を RTX 4070 と llvmpipe の同期 C++ 描画と照合した。160×96 RGBA8 は両環境で全画素一致した。[比較素材と結果](../../.cache/rewrite/p4-image-geometry/)

## P4 — Image Effect からのシーン FBO 出力（2026-11-20）

先行 Image と後段の Effect を持つ比較素材で、名前付きローカル FBO から `_rt_FullFrameBuffer` または別名 `_rt_MipMappedFrameBuffer` へ `copy` した。C++ Scene を禁止した Rust 描画と同期 C++ 描画の 160×96 RGBA8 は RTX 4070 と llvmpipe の両方で全画素一致した。同一パスの読み書き先が同じシーン FBO になる経路は準備時に検出する。[比較素材と結果](../../.cache/rewrite/p4-image-scene-output/)

11 月 23 日は両方の FBO 名を Effect の描画先に直接指定し、ヘッドレス Sway と Mesa 26.1.8 で 160×96 の RGBA8 が C++ Scene と全画素一致した。この構成は実 GPU と実作品では未検証。シーン全体を参照する他の FBO 名の対応は残る。

## P4 — Image Effect からのシーン FBO 読み取り（2026-11-19）

`authored-size` と `puppet-effects` の素材で、先の Image を含むシーン FBO を後段の Effect が名前付きローカル FBO へ取り込む。取り込みは `copy`、`bind`、Material の `textures` で確認した。`_rt_MipMappedFrameBuffer` は `_rt_FullFrameBuffer` と同じ入力を参照する。シェーダーの `g_Texture0Resolution` には、そのパスが読むシーン FBO の 160×96 とローカル FBO の 64×64 がそれぞれ渡ることを確認した。

C++ Scene の生成・計画・描画を禁止した通常の Rust CLI と同期 C++ 描画で、160×96 RGBA8 が RTX 4070 と llvmpipe の両方で一致した。シェーダーの既定テクスチャと縮小シーン FBO は未移行。[比較素材と結果](../../.cache/rewrite/p4-image-scene-fbo/)

## P4 — 親レイヤーの表示プロパティ（2026-11-19）

`authored-size` の Image を親グループに入れ、親の真偽値プロパティを再生時刻を固定したまま false → true → false と更新した。C++ Scene の生成・計画・描画を禁止した Rust 描画を、共通評価器を使う従来の C++ 描画と比較し、各状態の 160×96 RGBA8 が RTX 4070 と llvmpipe の両方で全画素一致した。通常 CLI でも実行中の `--set-property` が子の表示に反映された。[比較素材と結果](../../.cache/rewrite/p4-image-visibility-property/)

## P4 — Image と Effect のタイムライン（2026-11-19）

`authored-size` 由来の Image の位置と可視性を単独トラックで動かし、0・250・500・1500 ms と巻き戻し後を同じセッションで撮影した。トラックを親に移した場合も子の画素は同じだった。回転と非一様スケールのトラックは 0・500 ms と巻き戻し後を照合した。`puppet-effects` 由来の単独 Effect 可視性トラックは 0・250・750・1500 ms と巻き戻し後を確認した。

C++ Scene の生成・計画・描画を禁止した Rust 描画で、対応する C++ の静的状態の 160×96 RGBA8 と全画素が一致した。RTX 4070 と llvmpipe の両方で確認した。名前付き・リンク付き・停止開始・イベント付きのトラックは C++ 経路が担当する。[比較素材と結果](../../.cache/rewrite/p4-image-timeline/)

11 月 23 日には、Base 親の XY 位置タイムラインで拡縮済みの子 Image を動かす実行時の撮影テストを追加した。最終パスに評価済みの変換と可視性を使い、中間 Effect は Image 内の座標で処理する。

## P4 — 親子 Image の変換と可視性（2026-11-19）

`authored-size` の矩形と `puppet-effects` のストライプ TEX を使い、親子 Image に非一様スケールと Z 回転を設定した。C++ Scene の生成・計画・描画を禁止して Rust CLI で撮影し、親子が表示される場合は同期 C++ 版と 160×96 の RGBA8 全画素が RTX 4070 と llvmpipe の両方で一致した。

親が非表示の場合は、共通 Rust 評価器を接続した従来の C++ 描画と全画素が一致し、子まで非表示になった。同期 C++ 版は子を表示する。Rust の回帰試験には同じ TEX を共有する親子も加えた。[比較素材と結果](../../.cache/rewrite/p4-image-hierarchy/)

## P4 — Effect の表示切替（2026-11-19）

`puppet-effects` 由来の Image 1枚で、独立した真偽値プロパティ2件を同じセッションで変更した。基底だけ、最終 Effect だけ、両方、名前付き FBO へ描く前段だけの4状態を、C++ Scene と Rust で比較した。RTX 4070 と llvmpipe の両方で各15,360画素の RGBA8 が一致した。C++ Scene の生成・計画・描画禁止下で、無効な値が拒否されて同じ画素を維持することも確認した。起動時の `--property mirror=1` も両環境で画素が一致した。[比較素材と結果](../../.cache/rewrite/p4-effect-properties/)

## P4 — Image の複数パスと Effect（2026-11-19）

`puppet-effects` のストライプ TEX、シェーダー、Material を使い、Image 1枚からパペット参照とアニメーション層を外して比較した。反転なしの基準、基底 Material に反転を追加するケース、Effect の1段・2段反転、名前付き FBO、半解像度 FBO への `copy` の出力を後段が読むケース、名前付き `bind` と `previous` の8通りを使った。C++ Scene の生成・計画・描画を禁止した通常の Rust CLI で撮影し、C++ Scene の FBO から取得した RGBA8 と照合した。

RTX 4070（NVIDIA 595.71.05）と llvmpipe（Mesa 26.1.8）の両方で、各素材の 160×96、再生時刻0の15,360画素が一致した。シーン FBO の対応範囲は[読み取りの検証](#p4--image-effect-からのシーン-fbo-読み取り2026-11-19)を参照する。Puppet は[Effect 合成後の描画](#p4--effect-合成後の-puppet-描画2026-11-20)を参照する。[比較素材・基準画像・ログ](../../.cache/rewrite/p4-image-effects/)

## P4 — 静的 Image の画素照合（2026-11-19）

単一 Material パス・静的な RGBA8 TEX 1枚の `authored-size` を通常の Rust CLI で 160×96、stretch、再生時刻 0 で撮影した。C++ の生成・計画・描画を禁止する検査では、従来経路がシーン計画で失敗し、Rust 描画経路は撮影に成功した。シェーダー変換には既存の変換器を使い、テクスチャ転送・Image パス・出力パスは Rust が実行する。

Mesa 26.1.8 の llvmpipe を使い、C++ Scene が RGBA8 FBO に描いた結果と Rust CLI の PNG を上左原点の RGBA8 に揃えて比較した。15,360画素で差分ゼロ、最大チャンネル差ゼロ。旧版と同じ出力時の異方性フィルタリングを適用し、矩形の輪郭も一致した。RTX 4070（NVIDIA 595.71.05）でも、同じ方法で全画素が一致した。両環境の回帰試験で Scene 停止後の CPU／GPU 予算返却を確認した。[llvmpipe の比較](../../.cache/rewrite/p4-static-baseline/mesa/) · [RTX 4070 の比較](../../.cache/rewrite/p4-static-baseline/nvidia/)

## P3 — mipmap 合計 256 MiB 超の TEX（2026-11-19）

準備ワーカーは読み込む mipmap と LZ4 展開に必要な領域を共有 CPU 予算に計上する。ネイティブ転送のコピーも同じ予算から確保する。単体の分割転送は合計 1 GiB までで、実際に受理できる容量は準備時に空いている予算で決まる。

隔離 niri で、RGBA8 の 8192×8192 と 4096×4096 の mipmap を持つ 320 MiB の TEX を、768 MiB の共有 CPU 予算で描画した。シェーダーで両レベルの期待色を確認し、描画側の TEX 再オープンは0回、停止後の CPU／GPU 予算は0だった。LZ4 展開と転送コピーは、それぞれ共有予算が足りない場合に拒否され、予算返却後の再試行で成功した。既存の動画 TEX 試験は一括再実行で期待する色が1つ欠け、隔離 niri の単独再試験で通過した。[描画試験](../../.cache/rewrite/p3-tex-over-256/draw.log) · [動画の再試験](../../.cache/rewrite/p3-tex-over-256/video-retry.log) · [Rust 試験](../../.cache/rewrite/p3-tex-over-256/rust.log) · [ABI 試験](../../.cache/rewrite/p3-tex-over-256/native.log)

## P3 — 非動画 B4 の静止 WebP（2026-11-19）

準備ワーカーは静止 WebP を Rust の別プロセスで復号する。Linux の `RLIMIT_AS` でアドレス空間を 128 MiB に制限し、子プロセスと受け渡し用メモリを共有 CPU 予算に計上する。圧縮入力は mipmap ごとに 16 MiB、RGBA 出力は TEX 全体で 16 MiB まで。復号の待機は mipmap ごとに 5 秒までで、中止時は子プロセスを終了して回収する。[Linux のリソース上限](https://man7.org/linux/man-pages/man2/getrlimit.2.html)

隔離 niri で非動画 B4 の合成 WebP を描画し、期待した色とアルファ、準備側の open 2回、停止後の CPU／GPU 予算返却を確認した。既存の B4 PNG と動画 TEX も通過した。単体では VP8 と VP8L の 2048×2048 合成画像を上限内で復号できた。原版の静止 WebP 実素材は未照合。[対象試験](../../.cache/rewrite/p3-webp/rust.log) · [描画試験](../../.cache/rewrite/p3-webp/draw-final.log) · [上限試験](../../.cache/rewrite/p3-webp/limits.log)

## P3 — BC7・RGBa1010102 と非動画 B4（2026-11-19）

BC7 と RGBa1010102 を Rust の準備経路に追加した。BC7 は OpenGL の BPTC 対応を確認して圧縮ブロックをそのまま渡す。RGBa1010102 は DXGI の R10G10B10A2 と同じく赤を下位10ビットに置く前提で、各チャネルが異なる合成素材を確認した。原版の TEX 実素材でのビット配置は未照合。[OpenGL BPTC](https://registry.khronos.org/OpenGL/extensions/ARB/ARB_texture_compression_bptc.txt) · [DXGI のビット配置](https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format#byte-order-lsbmsb)

B4 の FIF 35 は動画フラグの有無でメタデータ上の動画と静止画像を区別する。B4 PNG は従来の Rust 経路で期待画素を確認した。走査した公式素材311件と Workshop の scene.pkg 86件では FIF 35 の静止画像は見つからなかった。この時点では、静止 WebP はデコーダー内部の作業領域を制限できず保留していた。[対象試験](../../.cache/rewrite/p3-tex-packed-final.log)

Rust の対象80件、C++ 契約2件、隔離 niri の描画3件が通過した。BC7・RGBa1010102・B4 PNG は期待画素と各素材の open 1回、停止後の CPU／GPU 予算0を確認した。既存の動画 TEX 描画試験も通過した。

## P3 — RGB と半精度浮動小数点の TEX（2026-11-19）

RGB888・RGB565・R16F・RG16F・RGB16F・RGBA16F の生 mipmap を Rust の準備経路に追加した。従来の OpenGL アップローダーは、この6形式を描画できなかった。Rust とネイティブ ABI で mipmap のバイト数を照合し、アップロードでは形式ごとのチャネルと型を指定して行を詰めて読む。実作品との互換性は未検証。

隔離 niri で全6形式の 3×3 合成素材を描画した。期待色との差は各チャンネルで1階調以内、素材の open は各1回、停止後の CPU／GPU 予算は0だった。既存のシェーダー既定 TEX と 130 MiB の TEX も再試験した。Rust の限定80件、C++ 契約2件、描画3件が通過した。[Rust・C++ 試験](../../.cache/rewrite/p3-tex-formats-final.log) · [最終描画試験](../../.cache/rewrite/p3-tex-formats/draw.log)

## P3 — 単体 128 MiB 超の TEX（2026-11-19）

初回の枠を超えた TEX は Rust の準備ワーカーが読み、128 MiB 上限の LWMP にメタデータを置き、既存の mipmap バッファを別スライスで渡す。当時は単体のスライス合計を 256 MiB に制限し、入力サイズと共有 CPU 予算も適用した。

隔離 niri の描画試験で、従来は容量超過になった非圧縮 RGBA 130 MiB の期待画素と停止後の CPU／GPU 予算返却を確認した。通常 CLI では展開後 256 MiB の埋め込み PNG の期待画素を確認し、ファイルの open は Rust の準備ワーカーで2回、描画側で0回だった。Rust と C のレイアウトおよび対象試験82件、描画試験3件、C++ 契約試験2件が通過した。[描画・Rust 試験](../../.cache/rewrite/p3-tex-segments-green.log) · [PNG の通常 CLI 試験](../../.cache/rewrite/p3-tex-segments-png/run.log) · [C++ 契約試験](../../.cache/rewrite/p3-tex-segments-native/final.log)

## P3 — 転送枠外 TEX の Rust 読込（2026-11-19）

初回の読込・展開・転送枠から外れた TEX を記録し、Rust の準備ワーカーが1件ずつ読んで追加パケットで渡す。共有 CPU 予算を使い、単体のパケット上限は 128 MiB。対応形式で容量を超えた場合は準備エラーを返す。既存の Rust アップロードパーサーが扱わない形式は C++ に残る。

隔離 niri の通常 CLI で非圧縮 RGBA 100 MiB と埋め込み PNG の展開後 72.25 MiB の画素を確認した。TEX は各試験で Rust の準備ワーカーが2回開き、描画側での open は0回。描画回帰試験で停止後の予算返却、CPU 準備試験で従来の合計枠を超える2件の保持、ABI 試験で v2・v15・v19 の複数追加と重複拒否後の再試行を確認した。[非圧縮 TEX](../../.cache/rewrite/p3-large-raw-tex/thread-verified.log) · [埋め込み PNG](../../.cache/rewrite/p3-large-image-tex/thread-verified.log) · [ABI 試験](../../.cache/rewrite/p3-tex-batches-native/green.log)

## P3 — パペットの再生速度変更とイベント配送（2026-11-19）

速度 0 から 1 に変える描画試験で、画像デコードを 350 ms 遅らせると、1 フレームで開始と表示の両マーカーを通過し、MDL の記述順で表示・開始が届いた。試験は停止中の背景画素を検査し、再開後の両マーカーを確認する。別フレームなら開始・表示の順、同じフレームなら記述順の表示・開始も受理する。隔離 niri の通常条件と 350 ms 遅延条件、既存のイベント配送契約試験が通過した。[描画試験ログ](../../.cache/rewrite/p3-event-debug/final.log)

## P3 — 入力上限と互換性の再検証（2026-11-18）

- **P3-1** — Image の形式だけを渡す TEX と、非アニメーション Particle のグリッドだけを読む TEX にもファイルサイズ上限を適用した。変更前は上限超過の Image で別素材まで処理が進み、Particle では上限超過を受理した。修正後は入力を読む前に対象 TEX を `LimitExceeded` とし、resolver・TEX・メタデータ・Particle・メッシュパケットの限定91件が通過した。[試験ログ](../../.cache/rewrite/p3-tex-input-limits.log)
- **P3-1／Particle** — 箱・円盤・球の発生位置と球の外向き初速を Rust に移した。C++ は乱数状態と抽選順を維持し、範囲内の単位乱数や速度を渡す。追加7件と既存 Particle 15件が通過した。Xvfb／llvmpipe の描画 ABI で各形状の callback、初速の配送、旧 v9 の登録拒否を確認した。[対象ビルドと Rust 試験](../../.cache/rewrite/p3-particle-spawn-final.log)
- **P3-2／P3-3** — MDL 入力39件、パペット評価6件、タイムライン評価15件、既存 Steam 実素材を使う追加4件が通過した。報告素材 `3796026374` と `3113287126` はローカル未配置。既存スキャナーでローカルの `scene.pkg` 86件、66モデル・82クリップを確認し、作者指定の非空マーカーは見つからなかった。報告素材と作者指定イベントは実素材の入手後に再開する。
- **P3-3／#731** — 原版 build `26168761` を隔離 Wine／Xvfb で動かし、英語の中央・右上とベトナム語・ロシア語の右上で AM/PM 表示を確認した。作品のコピーで時計色を赤・緑・青に設定すると原版の表示色が言語ごとに切り替わった。Linux 通常 CLI では各条件の右上に時刻数字が見えたが、原版の色付き AM/PM は画像で識別できなかった。解像度と撮影時刻が異なるため、時計全体の一致は未判定。[画像・比較条件・素材ハッシュ](../../.cache/rewrite/p3-731-original/RESULTS.md)
- **P3-5** — この時点で、通常 Rust CLI の Scene 準備は型付きパケット付きの `submit_with_meshes` を使用し、パケットなしの `Preparation::submit` はテストが使用していた。旧同期 C ABI は ABI 試験と比較用呼び出しに残り、当時の Nix の既定パッケージは C++ CLI を提供していた。現在の既定パッケージは `rust-app`。[パッケージ定義](../../flake.nix)

## P2 — 音切れ対策後の録音

Web の PCM 開始・再充填（`9e5c91b`）と Video の連続ループ（`af0663c`）を適用後、private Pulse で3音源を45秒ごとに切り替え、通常負荷・高負荷で各10分録音した。時計校正前の解析では、測定区間内の両チャンネルで2サンプル以上連続する無音を候補とした。候補の前後とも Video の 800 Hz が優勢なものは両条件で0件、Web の 1200 Hz が優勢なものは通常4件（各22 ms）、高負荷17件だった。近接する音源の識別だけでは途切れの原因は確定できない。

製品に近い出力構成で、試験用 null sink の時計は約 +251 ppm 速く、分数時間を繰り越す補正後は約 −0.18 ppm だった。補正後の各10分の再収録では入力ハッシュと生録音の有効性を確認した。音源別の判定と物理出力の AV 同期は未確認。測定ホストには `.cache/rewrite/p2-loop-gap/` 配下の `{normal,stress}-10min/integrity-summary.json`、`pulse-clock/README.md`、`calibrated/{normal,stress}-10min/measurement-complete.json` が残る。[Web の実装・回帰試験](../../crates/media/src/web/audio_output.rs)・[Video の周回試験](../../native/mpv/tests/loop.py)

## P2 — AV再測定と20msキューの通常／高負荷10分試験（2026-11-17）

30秒warmup後60秒×3回のソフトウェア観測を実施し、区間内の39切替のdrawable変色区間は284.161〜316.548msだった。録音と診断ログの欠落はなかったが、Web音声に32frame（0.667ms）の無音を検出した。Pulseモデル時刻の非単調と物理表示・音響出力の未校正も残るため、正式AV合格にはしない。[条件・一次記録・除外試行](../../.cache/rewrite/p2-av-soak/RESULTS.md)

同じ3素材・45秒timerで通常／高負荷各10分も完了した。高負荷はCPU 24 workerとRTX 4070のoffscreen描画を併用し、使用率medianはCPU 81.04%、GPU 90%（通常6.79%、29%）だった。両録音は連続性を再照合し有効だったが、Webの両ch完全無音は通常114件・合計76.0ms、高負荷47件・合計149.2msで、最長は0.667→15.750msだった。各条件1回の観測であり、件数だけで改善とは判断しない。補助診断の完結したSDL生成トレースでも末尾32frame無音を確認し、同形の途切れがPulseより前にもあることを切り分けた。補助試行のPulse録音は無効のため、AV判定には使っていない。

Videoは通常／高負荷とも素材のループ境界付近で8件の無音を検出した。旧100ms設定の90秒対照でもループ時の無音が再現し、Webの32frame無音も保存済み旧試行にあった。どちらも20ms化で初めて生じた現象ではないが、キュー長の寄与や内部の発生箇所は未確定。音切れなしの判定、物理AV校正、他AO、当時の耐久試験はこの時点で未完了（[現在の受け入れ条件](ACCEPTANCE.md#容量設定耐久性)）。今回は計測用helperと記録のみを更新し、製品コードは変更していない。

## P2 — VideoのPulse出力キュー修正（2026-11-17）

mpvの`pulse-buffer`要求を既定100msから20msへ変更した。AO選択、個別音量の名目カーブv³、線形fade gain、mute／unmuteのFIFO順序は維持した。診断用差し替えを使わない通常製品経路のScene→Video→Web・28秒試行では、mpvの実キューは約15〜20ms、同じ録音PCM上の新旧音源50%点差はVideo入で約7〜8ms、Video出で約−5msへ縮小した。前回の約75〜82msの遅れは再現しなかった。20ms包絡窓・5ms hopの観測幅では残差は0を含み、確定した物理AV差とはしない。[修正・実PCM・再現条件](../../.cache/rewrite/p2-video-queue/RESULTS.md)

実mpv probeでは音量1／0.5／15/128の定常PCMが入力×v³と一致し、300ms上下fadeの10→90%は239.876〜240.334msだった。ミュート中のraw stereo PCMは無音で、gain 0.125での解除時にもfullへの飛びはなかった。非表示workspaceのVideo同士・音量64の試験でも、約997msの提示待ち中にmixとPCMが進行した。この修正時点では正式AV、他AO、30秒warmup後60秒×3、長時間高負荷は未完了だった。20msは要求バッファであり、実機の上限保証ではない。

## P2 — AV同期の遅れと出力キューの切り分け（2026-11-17）

正式AV受け入れは未完了。Scene→Video→Webの可視・focusした28秒試行を、観測器あり／なしで各1回実施した。録音PCMの同じサンプル軸で新旧音源の50%点を比べると、Video側の変化が約75〜82ms遅れた。mpvのPulse出力キューは約81〜100ms、Scene／Webは約3〜8msだった。製品コードを変えず、private sinkへの接続要求だけを100msから20msへ縮めた診断試行では、実キューが約13〜20msへ縮み、差の推定値も約4〜9msへ縮んだ。残差は20ms包絡窓・5ms hopの観測幅内であり、確定したAV差とはしない。出力キューを主要因へ絞ったが、この切り分け時点では20ms設定の製品採用や他AOの検証は行っていない。[条件・一次記録・診断介入](../../.cache/rewrite/p2-formal-av/RESULTS.md)

Videoの実定常色が期待と1階調違い、解析器がVideoを飛ばして異なる切替を誤対応させる問題も見つかった。rawを維持し、色だけを校正した派生解析では通常2試行12切替のdrawable変色区間は288.580〜313.002msだった。Pulseモデル時刻の後退も残り、絶対AV差には使っていない。画面の物理提示と音響出力は未測定。正式30秒warmup後60秒×3は、出力キューと計測校正の課題を残して未実施とした。有効3試行の録音欠落はなく、解析helper7件も成功。重複実行中に録音が無効となった2試行は除外した。

## P2 — Videoの線形PCMフェード（2026-11-17）

mpvはvolumeプロパティを三乗してPCMへ掛けるため、以前の指定100×個別音量v×fade gain gでは実効係数がv³g³になっていた。100v∛gへ補正し、名目上の個別音量カーブv³を保ってfade gainを線形PCM乗算にした。整数AOの1/256 gain量子化を避けるためfloat出力を要求した。初期gain 0、Loading中の非0拒否、異常値拒否、mute→音量0／補正音量→unmuteのFIFO順序は維持した。[一次記録・条件・再現手順](../../.cache/rewrite/p2-video-linear/RESULTS.md)

private Pulseのmedia API probeで、AO・sink・monitorすべて48kHz stereo float32を確認した。128/128・64/128・15/128の3音量で、300ms rampのPCM 10→90%は上り／下りとも推定239.74〜240.59ms。全窓の直線からの最大残差は定常振幅比0.00314、逆方向の段差は観測しなかった。gain=1の振幅はv³と一致し、再生中muteでgainを上下させても安定区間1.575秒のraw stereo peakは0。gain=0.125で解除した際のraw peakも、その個別音量の全gain定常値の12.5%だった。維持したのは名目音量カーブで、旧整数AOが15/128を無音へ丸めていた結果まで維持したものではない。

製品windowでもScene→Video→Webのvolume 128と、2 Video間のvolume 64／15を、非表示workspaceへの移動・復帰を含めて測った。timer切替の10→90%推定は238.77〜241.00ms、mpv出力・sinkはfloat32le、定常振幅は各入力clipのv³と一致した。起動時の約255〜256msとcloseの急減はtimer切替へ含めない。windowの動的mute操作は未接続で、再生中mute/解除はmedia API seamの実PCM試験として区別する。

AudioMixの3件は旧版で2件Red、修正版で成功。実mpvの準備・mute/解除・音量1件、core終了1件、FIFO 2件と合わせ7件、実PCM probe、関連window実機4件、対象binary build・media lib/testsのstrict Clippy・変更Rustのformatが成功した。独立コード・測定・文書レビューを実施した。全体test/buildは行っていない。初回window-15の録音backlogは無効とし、同じ条件の再試行を採用した。

解析は20ms窓・5ms hopのサンプル軸で、media API probeの10→90%区間幅215〜265ms（windowは210〜270ms）から、0→100%の300ms±1frameや物理AV差の正式合格までは導かない。mpvのfloat指定はidealで、他AOの最終形式は未検証。s16 sinkの別対照では通常のサンプル量子化も確認した。正式AV、他出力経路、30秒warmup後60秒×3・3画面／span・耐久は残る。

## P2 — 非表示ウィンドウのフェード・音声進行（2026-11-17）

非表示workspaceのeglSwapBuffers待ちでin_flightが残る間、ActiveWindowの早期returnが準備・フェード時計・音声制御まで止めていた。旧版の意図的な非表示試験では、約1秒の提示待ちに対してmix終端が約998msへ遅れ、PCMの増減が一段へ飛ぶ例を再現した。時計とScene/Web/Videoの音声制御、未提出候補の準備を提示待ちから分離した。提示済みstateが参照する画像・Video credit・停止解放とwriter再利用は、引き続きconsumer fenceまで保留する。終端gainとclose時の無音化も再試行する。[条件・一次記録・再現手順](../../.cache/rewrite/p2-hidden-swap/RESULTS.md)

提出時のsession・mix・最終要求を保存し、古いmixのackを現在の最終要求の成功へ使わない。途中mix 0.8467のフレームを保持した試験では、内部mixは300.265msで完了し、785.196ms後の旧frame ackでは完了せず、1780.137ms後の最終frame ackを待った。held中のWeb host失敗では旧Sceneのgainと実PCMを復帰させ、対象フレームのack後に失敗sessionを回収した。

Scene→Video→Web→Sceneの32秒試験では、5切替中4切替が約995〜998msの提示待ちと重なり、mix終端は299.27〜300.66ms、候補Readyはすべて期限前だった。Scene/Webのcallback PCMの10→90%推定は234.90〜245.25msで、生成時刻の診断として段階的な増減を確認した。Videoの800Hz Pulse monitor包絡も停止せず進んだが、10→90%は125〜180ms。採用mpvがvolumeを三乗してPCMへ掛ける既存の非線形カーブと整合し、全種類の線形PCMフェード合格とはしない。物理AV差は測定していない。初回表示確認も含む最終版のGL観測器なし23秒追試では、最大999.94msの提示待ち中も4切替のmix終端299.19〜300.28ms、期限→開始0.05〜0.47msを確認した。Pulse monitorのScene/Web包絡も進行した。

初回CLI成功直後に旧mixの画素を読む2件の回帰を検出し、起動中の全フレームをPresentCompleteで直列確認するよう修正した。初回成功後はConsumerReadに固定し、通常再生へPresentComplete待ちを追加しない。新しい非表示workspace E2Eは旧版でRed、修正版でGreen。フェード途中のWM_DELETE試験は要求時と実際の閉鎖処理時を区別し、daemon生存中の音声回収と終了を確認した。提示完了・旧回収・次timer開始を300msへ偽って前倒しせず、非表示中の物理描画や4秒周期全体を保証した結果とはしない。

新しいsnapshot unit 1件・timer unit 2件、window実機14件、platform実機1件、解析helper 7件、対象binary build・app限定strict Clippy・変更Rustのformatが成功した。全体test/buildは実行していない。独立コード・測定・文書レビューを実施した。CEF store pathの利用不能、録音backlogの無効試行、host特定失敗の試行は成功へ含めず再実施した。正式AV、Videoの線形PCM gain、30秒warmup後60秒×3、3画面／span・耐久の受け入れは残る。

## P2 — ウィンドウの切替遅延修正と再測定（2026-11-16）

4秒timerの遅延を、旧contentの回収後にタイマーを始め、期限後に次項目を準備する順序へ切り分けた。期限は最終フレームのconsumer ackに対応するPresentedから測り、表示中に次の1項目をgain/opacity 0で準備するよう修正した。Readyでも期限まではfadeせず、最大2contentとfence・旧回収の待機を維持する。失敗後はintervalを置く。Videoは準備直後のpauseと未開始候補の描画除外で、期限まで先頭フレームを保持する。描画間隔もrender開始から測り、描画コストの加算を避けた。[修正と測定の詳細](../../.cache/rewrite/p2-window-timing/RESULTS.md)

前回の340.65〜348.16msの変色中にはeglSwapBuffersの133.94ms停止が、5.773秒滞在中には約1秒の停止が重なっていた。swap interval 0だけにした対照でも約980msの停止が残ったため、そのEGL変更は撤回した。前回は開始時focusだけを記録しており、測定中の前面・可視状態は保証できていなかった。試験窓だけを320×192のfloating配置にし、workspace activeを約0.2秒間隔で記録した追試では、667〜997msのswap停止4件の区間内のworkspace観測がすべてinactiveだった。非表示状態との関連は確認したが、WM/ドライバー内部の発生源や被覆状態は未確定。

同じfloating配置・Scene／Webの旧版は画素の端点滞在4.044〜4.271秒、新版は4.004〜4.014秒だった。新版の6切替はすべて期限前にReady、内部期限からfade開始まで0.49〜1.06ms。Scene／Video／Webの34秒×3では、1秒級のswap待ちが入った2試行を合格へ含めず、残る試行の7切替は0.07〜1.07ms、画素滞在4.000〜4.034秒、変色区間の観測上下限285.98〜310.90msだった。可視状態を追跡した別の34秒試行の7切替は0.14〜1.25ms、内部mix終端299.12〜300.70ms。変色の観測上下限は285.64〜316.69msで、最後の1件は固定上限316.667msと境界が重なるため厳密合格にしない。その後の非表示workspaceではswap待ちを再観測した。

timer unit 2件、動画保持の負対照Red・修正版Green、window実機E2E 13件、対象binary build・app限定strict Clippy・変更Rustのformatが成功した。音声測定は専用Pulse null sinkで行い、完了runはvalid=true／issues=0、close後はデーモン生存中に無音用pacatの1本へ回収した。独立コード・測定レビューを実施し、動画の期限前再生を修正した。全体test/buildは行っていない。

先行準備したWebのJS・animation・AudioContextは既存どおり準備開始から進み、表示前に一回限りの動作・音声が進むことがある。Web時計の凍結や全素材の先頭時刻保持は実装していない。非表示時の描画・音声進行、物理提示・正式AV同期、30秒warmup後60秒×3、3画面／span・分／時の受け入れは残る。X drawableの観測区間、内部mix終端、consumer ack、物理scanoutを同じ時刻として扱わない。

## P2 — 独立ウィンドウの実音声・切替時刻の診断（2026-11-16）

niri／Xwayland・RTX 4070、60fps、4秒timer、音量128の隔離デーモンで、Scene（400Hz）・Video（800Hz）・Web（1200Hz）の実PCMと中央画素を測定した。要求160×96に対し、WM配置後の実ウィンドウは935×1009。音声は専用Pulse null sinkに隔離した。製品コードは変更していない。[条件・結果・再現手順](../../.cache/rewrite/p2-window-av/RESULTS.md)

| 開始時focusの条件 | 切替数 | 変色区間の観測上下限（全件を通じた範囲） |
| --- | --- | --- |
| Scene／Web、26秒、SDL/EGL観測器なし | 5 | 279.78〜309.66ms |
| Scene／Video／Web、34秒、SDL/EGL観測器なし | 6 | 275.76〜301.55ms |
| Scene／Web、26秒、SDL/EGL観測器あり | 5 | 4件は294.71〜305.80ms、1件は340.65〜348.16ms |

Videoの実測定常色(0,255,1)に合わせた解析は、raw指定色(0,255,0)を残して別ディレクトリに保存した。上表はX drawableの端点近傍4観測による区間であり、全フレームや物理提示時刻を捕捉した結果ではない。観測器自身も描画時刻に影響する。非focusの初回では中間色なし・端点間隔約3msを観測し、focus照合に失敗した別runはsampling前に中止した。これらを合格へ含めず、300ms±1frameの基準も変更していない。

開始時にfocusした3runはrecorder valid=true／issues=0で、停止後もデーモン生存中に音声入力が無音用pacatの1本へ戻った。実音声の段階的な増減は確認したが、Pulse時刻モデルはブロック境界でサンプル時刻が逆行するため、絶対AV差の算出を抑止した。SDL callbackのPCM生成時刻と画素の比較では、Web流入3件の10%到達差が推定+50.63／+51.05／+1.49msだった。これは音声機器から聞こえる時刻の差ではない。4秒指定の完全な端点間の滞在は、観測器なしのScene／Webで4.046〜4.282秒、混在で4.239〜4.397秒。観測器ありでは約5.773秒の滞在も記録し、いずれも準備と観測の影響を含む。

解析の合成信号・異常入力・時刻逆行6件とデバイスID再利用1件が成功し、独立測定レビューでブロック境界の逆行検知を修正した。製品の全体test/buildは実行していない。正式なAV同期・切替精度は未合格。物理時刻の校正、観測器なしでの範囲外区間の再現と原因切分け、内部期限・準備・提示の分離、30秒warmup後60秒×3、3画面／span・分／時・ミュート／個別音量・失敗回復は残る。現行の受け入れ条件に独立したAV差・期限遅延のms閾値はなく、今回追加していない。

## P2 — 独立ウィンドウのプレイリスト接続（2026-11-16）

通常 CLI の `--playlist <name> --window <geometry>` を接続した。カタログはウィンドウごとの worker で読み、項目の選択はデスクトップと同じ Cursor を使う。保存を行わない `Persistence::Volatile` の遷移で最大2項目を保持し、300msの同じ mix を映像・ゲインへ渡す。ウィンドウIDと表示用DMA-BUFは項目から独立させ、提示fenceの返却後に次のフレームを作る。最終フレームの表示と旧項目の回収が済んでから切替を完了する。初回のCLI成功後にウィンドウを再作成しない。

niri／Xwayland・RTX 4070 の隔離デーモンで、同一ウィンドウの赤→緑→赤、Scene→Video→Web→Scene、受付後のCLI切断、破損項目の失敗後の継続、フェード途中のcloseと再オープン、不正カタログ、2ウィンドウの独立した寿命を確認した。本番の割当・設定世代は変えず、close後に公開windowセッションと提示スレッドが消えた。混在試験ではCEF子プロセスの終了も確認した。初期のsingle Videoの提示待ちは、音声無効時のgain条件修正が入る前のバイナリで失敗し、更新後は成功した。[初回 Red](../../.cache/rewrite/p2-window-playlist/window-red.log) · [Video の途中失敗](../../.cache/rewrite/p2-window-playlist/video-first-present-red.log) · [E2E](../../tests/rewrite/test_daemon_window.py) · [最終結果](../../.cache/rewrite/p2-window-playlist/e2e-final.log)

レビューで、旧項目のゲイン受付漏れ、Webが以前のmixの送信成功を参照する経路、描画owner喪失後の終了待ちを修正した。Webは送信成功した音量・gain値を照合する。専用のnested niriを終了させる試験は、window消滅と約0.096秒後のデーモンexit 1を確認した。音声有効設定の混在試験はSDL dummy出力・音声ストリームなしの素材で通過したが、この時点では実音声のフェード・AV同期は未検証で、後続の限定測定を上記に記す。[Web受理のRed](../../.cache/rewrite/p2-window-playlist/web-gain-red.log) · [Web受理2件](../../.cache/rewrite/p2-window-playlist/web-gain-green.log) · [owner喪失](../../.cache/rewrite/p2-window-playlist/owner-loss.log) · [音声設定](../../.cache/rewrite/p2-window-playlist/audio-enabled.log)

appの関連109件、runtimeのsession47件、Web受理の2件が成功した。最終実機グループはwindow12件・撮影4件が成功し、実3画面を指定する撮影1件は未実施。外部の障害注入を要する既存5件も未実施。Webのlib単体試験は既存のPNGリンク順で通常入口のlinkに失敗したため、その対象だけ末尾に `-lpng16` を指定して実行した。対象バイナリのビルド、限定strict Clippy・format、デスクトップのScene／Web playlistと通常ウィンドウの再生併用も成功した。全体テスト・buildは行っていない。[app](../../.cache/rewrite/p2-window-playlist/app-final.log) · [runtime](../../.cache/rewrite/p2-window-playlist/runtime-final.log) · [lib試験のlink](../../.cache/rewrite/p2-window-playlist/web-gain-test-link.log) · [Clippy](../../.cache/rewrite/p2-window-playlist/clippy-final.log) · [デスクトップ回帰](../../.cache/rewrite/p2-window-playlist/desktop-regression.log) · [併用](../../.cache/rewrite/p2-window-playlist/coexist.log)

秒・分・時の変換と順序は既存Cursorを共有し、今回の実機window試験は秒指定。windowでの分・時の実時間計測、実音声の正式AV同期、正式な提示時刻・性能・資源予算・耐久の受け入れは残る。読み込み中のカタログI/Oの強制中断は行わず、close／終了時は開始済みworkerを待つ。P2-2全体の完了とはしない。

## P2 — プレイリストの通常再生接続（2026-11-16）

通常 CLI の画面別 `--playlist` を接続した。カタログ名・パス・明示初期項目を保存し、各項目のパスと共通設定を既存の非同期準備・300ms遷移へ渡す。カタログは設定 worker で読み、timer の秒・分・時、逐次順・各周ランダム順を扱う。自動送りは `Persistence::Advance` で保存を行わず、反映前に保存済み割当・世代と新しい要求の有無を確認する。項目失敗時は旧表示を維持し、次の期限に次候補へ進む。

制御試験では、初回解決・保存指定の維持、秒／分／時の期限、項目失敗後の継続、Stop／Resume、通常選択による失効、復元・再接続を確認した。旧実行経路では具体的な項目パスが渡らず Red、初期実装では失敗後に送りが止まった。専用の Advance 契約へ分離して Green とした。初期項目の `/./` を含む表記差も、カタログと同じ正規化に揃えた。[初回 Red](../../.cache/rewrite/p2-playlist/integration-red.log) · [失敗後の送りの Red](../../.cache/rewrite/p2-playlist/failure-red.log) · [制御試験](../../.cache/rewrite/p2-playlist/app-final.log) · [復元](../../.cache/rewrite/p2-playlist/restore.log) · [Advance 43件](../../.cache/rewrite/p2-playlist/advance-green.log)

隔離 niri／RTX 4070 の通常 CLI で、Scene・Video・Web の2秒指定を実行し、CLI終了後の赤→緑→赤の画素変化と、保存済みプレイリスト・設定世代の不変を確認した。Video は初回の厳密な赤判定でRGB(255,1,1)を観測し、YUV/RGB変換を考慮したチャンネル差4以内で赤・緑を判定した。経過時間は初回CLIの成功応答後を起点とした。1分指定の Scene は59.5秒未満に赤を繰り返し確認し、約65.3秒で緑を観測した。秒指定の Scene／Web の後続試験は約2.6秒で緑になった。時間単位の反映は確認できたが、準備・提示・観測の遅延を分離しておらず、指定期限から最終提示までの精度・性能の合格とはしない。時指定は時計注入で検証し、実時間1時間の試験は行っていない。[Scene／Web](../../.cache/rewrite/p2-playlist/live-seconds-web.log) · [Video](../../.cache/rewrite/p2-playlist/live-video.log) · [1分試験](../../.cache/rewrite/p2-playlist/live-minutes.log) · [E2E](../../tests/rewrite/test_daemon_playlist.py)

関連 app 122件（復元の追加1件を含む）、runtime の session 43件、実機 E2E 4件が成功した。外部の障害注入を要する既存5件は未実施。対象バイナリのビルド、app／runtime限定の strict Clippy、変更範囲の format と差分検査も成功した。独立コードレビューで見つかった2件を修正し、再レビューで修正必須の指摘はなかった。全体テスト・buildは行っていない。[app Clippy](../../.cache/rewrite/p2-playlist/app-clippy.log) · [runtime Clippy](../../.cache/rewrite/p2-playlist/advance-clippy.log) · [format](../../.cache/rewrite/p2-playlist/format-final.log)

今回の上限はカタログ1MiB・256項目。遅延0と `videosequence=true` は明示的に拒否し、timer以外は自動送りしない。この時点では独立ウィンドウのプレイリストは未接続で、後続結果は上記に記す。3画面／span、音声付き切替、必須環境の正式な切替時刻・性能・耐久の受け入れは残る。P2-2全体の完了とはしない。

## P2 — 動画の上下方向・撮影併用・低FPS（2026-11-16）

- **P2-1／動画** — 報告素材 `3314492008` の4K撮影で上下反転を再現した。libmpv のフレーム準備と保持画像のコピーを、Scene と同じ OpenGL の下端原点に揃えた。上下が赤・青の動画は修正前に PNG・BMP・JPEG すべてで失敗し、修正後は撮影と Xwayland ウィンドウの双方で期待色になった。実素材も0msのPNG・900msのJPEGを3840×2160で保存し、元動画との向きを確認した。再生位相と色変換は固定しておらず、全画素互換の判定には使わない。[Red](../../.cache/rewrite/p2-capture-remaining/orientation-red.log) · [Green](../../.cache/rewrite/p2-capture-remaining/orientation-green.log) · [実素材](../../.cache/rewrite/p2-capture-remaining/reported-video-green.log)
- **P2-1／併用** — 実機 niri／RTX 4070 の DP-2・HDMI-A-1・DP-1 で、3画面独立と span の Scene 再生中に0ms・150ms撮影を行い、撮影画素と、本番の割当・設定世代・セッションの不変を確認した。稼働中の Xwayland Scene ウィンドウとの併用では、撮影後も期待画素と提示スレッド1本を維持し、閉じた後に回収された。試験は隔離したデーモンを使用し、終了後に元のレイヤー構成へ戻った。[E2E 9件](../../.cache/rewrite/p2-capture-remaining/final-e2e.log)
- **P2-2／低FPS** — 製品の受理範囲を30／60限定から1〜60 FPSへ変更し、既定30・上限60を維持した。desktop・window・撮影の公開受付、CLI の値保持、既存の提示間隔・CEF 設定への転送を確認した。隔離 niri では Scene／Video／Web × 1・15・24・30・59・60 FPS の18条件で受付・status反映・描画提出・正常終了が成功した。ただし30／60の各条件でも2.2秒の観測中に提出1回に留まり、指定した頻度や負荷の受け入れは未判定。Scene の評価・描画は提示間隔の判定より前に実行されるため、今回の接続を負荷削減の証拠にしない。[Red](../../.cache/rewrite/p2-low-fps/red.log) · [実機ログ](../../.cache/rewrite/p2-low-fps/live.log) · [観測値](../../.cache/rewrite/p2-low-fps/results.json)

関連 Rust 46件、撮影・ウィンドウ E2E 9件、対象バイナリのビルド、app 限定の strict Clippy と変更した Rust 4ファイルの format が成功し、独立コードレビューで修正必須の指摘はなかった。依存全体を含む Clippy は未変更の scene 内の既存7件、全体 format は今回の変更外の `crates/app/tests/scene_backend.rs` で停止した。全体テスト・build は実行していない。[Rust](../../.cache/rewrite/p2-capture-remaining/rust-final.log) · [app Clippy](../../.cache/rewrite/p2-capture-remaining/clippy-final.log) · [対象 format](../../.cache/rewrite/p2-capture-remaining/format-scoped.log) · [全体 format](../../.cache/rewrite/p2-capture-remaining/format-final.log) · [既存 lint](../../.cache/rewrite/p2-low-fps/clippy.log)

未入手の報告動画 `3005368270`、最終 Nix 配置、下記の Web 撮影の一時的な黒画素、低FPSの実頻度・負荷とその他の既存再生オプションは残る。この時点で未接続だったplaylistの後続結果は上記に記す。P2-1・P2-2全体の完了とはしない。

## 画面外撮影・物理切断・互換性の検証（2026-11-16）

- **P2-1／#469** — 通常 Rust CLI と隔離した実行プロセスを使い、niri／RTX 4070 で Scene の PNG・BMP・JPEG、動画の 0 ms と 900 ms（赤→青）、Web の上下方向、欠落した保存先での失敗、受付直後の切断後の保存を確認した。隔離 niri 上で稼働中の Scene と撮影を併用し、割当・設定世代・セッションが変わらないことを確認した。撮影は既定 1920×1080、同時に1件で、解像度は `--window` で指定できる。この時点では報告動画、複数画面と Xwayland での撮影、最終 Nix パッケージは未検証だった。後続の結果は上記の「動画の上下方向・撮影併用・低FPS」を参照する。[撮影試験](../../tests/rewrite/test_daemon_capture.py) · [試験結果](../../.cache/rewrite/p2-capture/final-check.log) · [併用ログ](../../.cache/rewrite/p2-capture/coexist.log)
- **P2-1／Web 撮影の未解決事項** — 撮影の回帰試験では Web の上部の検査画素が初回実行で黒になった。再試行3回はすべて期待画素と一致し、原因は未特定。[初回ログ](../../.cache/rewrite/p2-window/regression-final.log) · [再試行](../../.cache/rewrite/p2-window/capture-recheck.log)
- **P2-1／独立ウィンドウ** — niri／Xwayland・RTX 4070 で通常 Rust CLI を実行し、ウィンドウマネージャーが指定寸法を変えた場合も、成功応答直後に Scene の期待画素を確認した。CLI 終了・受付後の切断で表示は継続し、`WM_DELETE_WINDOW` 後にウィンドウ・セッション・提示スレッドが消え、再び開けた。Video の初回と後続フレーム、Web の上下方向も画素で確認した。隔離 niri の稼働中の Scene と併用し、割当・設定世代・本番セッションが変わらないことを確認した。GPU の直接試験では、共有 DMA-BUF を再利用した2フレームと、回収後の追跡予算 0 を確認した。[E2E 試験](../../tests/rewrite/test_daemon_window.py) · [試験結果](../../.cache/rewrite/p2-window/e2e-final.log) · [GPU 試験](../../.cache/rewrite/p2-window/platform-size-live.log)
- **P1** — 専用ホストで DP-2、HDMI-A-1、DP-1 を順に切断した。一部切断時は同じ Scene と期待画素を維持し、全切断後に Scene 所有 GL 資源、借用 FBO・テクスチャ、EGL コンテキストの順に解放した。再接続した出力で新しい EGL 世代を作り、同じ画素を確認した。既存のモノリシック C ABI ホストを使用した。製品の割当復旧、ドライバー内の資源、PSS の増加は別途検証する。[物理切断ログ](../../.cache/rewrite/p1-hotplug-integration/physical.mzjYXl/run/host.log)
- **P1 LSan** — 独立した Fontconfig 診断を再実行し、設定保持で 288 bytes、設定破棄で報告が消えることを再現した。実プロセスでは Pango と Text の利用終了順と明示回収が未確認で、Wayland LSan は未合格。
- **P3-2** — `input_mdl` 39 件、`evaluation_puppet` 6 件、ハッシュを照合したローカル素材試験 3 件が成功した。原版 build 26168761 の命令 `0x1401d71e1–0x1401d7437` から、sora の MDLS0002 の骨別 76 バイト列が平面上の点を矩形内判定または距離で骨に割り当てることを確認した。Rust はこの列を読み飛ばす。点配列の用途と描画への影響、特殊フラグ付き子骨、グループをまたぐ共有 IK は未照合。報告素材 `3796026374` と `3113287126` は未入手。
- **P3-3／#731** — `Simple_Audio_Bars` の整数バーと真偽値マスクの乗算を変換時に補正した。未加工の Steam 作品 `3299228616` を niri／RTX 4070 で撮影し、英語の中央・右上、ベトナム語・ロシア語の右上で、選択位置に時計が1組だけ表示された。隔離 niri で通常再生中に位置と言語を変更し、中央から右上へ移った後も中央に時計が残らないことを確認した。`project.json` と `scene.pkg` の SHA-256 は撮影前後で一致した。原版との全体比較と、診断時に観測した `getTextureAnimation` の対応は残る。[撮影ログ](../../.cache/rewrite/p3-731/unmodified/capture.log) · [中央・右上の比較](../../.cache/rewrite/p3-731/unmodified/clock-comparison.png) · [再生中の切替](../../.cache/rewrite/p3-731/unmodified/live-clock-comparison.png)
- **P3-4** — Particle 評価15件、TEX 読込20件、TEX メタデータ8件と、埋め込みフレーム表の優先順位を再確認した。原版命令 `0x140236573` と呼出先 `0x140251f00` は活動終了した子を別配列に保持する。現行 C++ は終了した子を破棄し、新規確保する。再利用時の初期化、FFT 帯域・ノイズ、作者による複数シーケンスの選択は原版との比較が残る。

## 残件の再監査（2026-11-15）

未コミット変更を含むコードと保存済みの検証結果で、採用16件と計画の残件を見直した。今回は新たな製品コード修正・製品機能の試験の再実行はしていない。Coffee Break は直前の実素材検証と利用者の目視確認を採用する。上流の Open 状態・採否のスナップショットと、ローカルでの解消判定は別に管理し、[台帳](ISSUES.json)の `local_verification` に判定・確認済み内容・根拠、既存の `wait_reason` に残件を記録した。

「解消確認済み」は記載した報告症状・経路の判定。「部分解消」はその部分を追加修正待ちから外すが、Issue 内の別条件が残ることを意味する。旧 C++ だけの修正を Rust 通常 CLI の完了根拠にはしない。

| Issue | 現在の判定 | 既存変更で確認できたこと | 残る作業 |
| --- | --- | --- | --- |
| #169 | 部分解消 | Rust の v3 bind・xdg-output 名解決・名前不在診断を模擬 compositor で確認 | 実機 v3 と別報告の Arch ハング。旧 C++ の固定 v4 bind は残る |
| #438 | 部分解消 | Rust の出力破棄・再登録、再接続制御と模擬イベント試験 | 製品での物理切断・同名復帰・span 再計算 |
| #448 | 部分解消 | Sound の ScriptableObject 化と `play()`、通常 CLI のイベントから PCM 出力まで | 順次再生、pause/stop、曲送りとループ設定。同一 Sound の複数ファイルはまだ同時登録 |
| #469 | 旧経路で部分解消 | 旧 C++ の初回動画フレーム待ちと撮影 fixture | Rust CLI の撮影操作は未接続。動画・複数画面での受け入れ |
| #626 | Coffee Break は解消確認済み | 通常 CLI で0019を読み、骨・重み・4レイヤーを評価し、髪・顔の分離がないことを確認 | 別作品3796026374の頭部追従と intro。Coffee Break の全画素一致は別の比較項目 |
| #628 | 部分解消 | CEF 別 host 化と、外部 loader 環境変数なしの Nix host の実描画・終了 | 報告された Arch/Ubuntu 配布ビルドの依存・起動条件 |
| #659 | 未解消 | Scene のキャプチャ・音声反応・切替時の解放は接続済み | recorder は100ms・7.6秒設定。10ms/750ms条件と長時間 backlog |
| #669 | 読込実装済み・報告素材未検証 | 0017の既知形式を合成入力と骨なしの実 camera で確認 | 作品3113287126の骨付き2モデルの読込・評価・描画 |
| #680 | 部分解消 | CEF host の1〜60 FPS指定、旧製品の低 FPS fixture | Rust CLI は30/60 FPSのみ。低 FPS の接続と実 GPU の頻度・負荷 |
| #718 | 静的な縮小無効は解消確認済み | 親 scale 0.5で字形が16 pxから8 pxへ縮む。原版比較も実施済み | スクリプトによる動的縮小と報告作品。原版との絶対寸法・配置差は別件 |
| #725 | 旧経路で部分解消 | 旧 C++ の D-Bus 不在・非同期取得。Rust は D-Bus アドレス未設定の隔離環境で描画 | 明示的なバス不在の製品確認、Rust 通常 CLI の MPRIS 更新・利用不可診断と実プレーヤー連携 |
| #727 | 単位変換は実装済み | Rust の秒・分・時変換とテスト | 通常 CLI の playlist は未接続。実際の秒・分指定の切替 |
| #731 | 非表示の非継承は解消確認済み | Image/Text/Particle の祖先可視性、複数階層と表示復帰 | 元作品3299228616の言語・位置によるグループ選択 |
| #732 | 未解消 | メソッド登録はあるが、Vec getter が非成分名を undefined にする経路と例外生成なしの JS_EXCEPTION が残る | メソッド取得・原因付き例外を JS 試験で再現・修正 |
| #733 | 日付文字列の型誤変換は解消確認済み | Text/Image の scriptproperties → JS → 通常描画で文字列保持と数値 Vec を確認 | 型誤変換について追加修正待ちはない。元作品全体は未検証 |
| #737 | 旧経路で部分解消 | 旧 C++ の2秒間隔の別スレッド取得・250ms問い合わせ期限と fake player 試験 | Rust 通常 CLI の MPRIS 更新接続、実プレーヤーの問い合わせ回数・フレーム時間 |

Issue 以外にも、次の「未接続・未照合」という概要記載を後続の実装・検証に合わせた。

- **通常再生への接続済み**：Scene 音声解析、Particle の主要評価演算・子生成、リンクしたタイムラインとシェーダー定数、二段エフェクトの切替・FBO 再配線・スキニング順。Particle の抽選・一部組立、FFT・ノイズ・時間刻みの原版照合は残る。
- **限定照合済み**：実素材由来の Bézier・`wraploop`、イベント追記 MDL の引数・周回順、sora の逆 bind と加算の参照姿勢、親付き Text の縮小。作者自身の非空イベント、同時刻の親子イベント順、特殊な骨・IK、Text の絶対寸法・配置は残る。
- **TEX 移管済みの範囲**：Image/Particle の転送枠内の TEX と動画ストリーム、親子 Particle の埋め込み TEXS 優先。生成リソース、転送枠外の読込、作者指定の複数シーケンスは残る。
- **worker 回収済みの範囲**：Settings と Project 準備 worker の停止・join。property query は JoinHandle を保持しておらず、全 worker の join 完了とはしない。

11月15日時点では通常 CLI の独立ウィンドウ・撮影・playlist・ポインター入力・Web プロパティ／音声解析、MPRIS 接続、稼働中の独立↔span再割当が残っていた。Rust レンダラー・SceneScript ホストへの移行と旧 C++ 削除、GUI/プレビュー/自動起動、正式 AV・性能・資源・耐久試験も完了の根拠は得られていない。既存の成功記録をこれら全体の合格へ拡張しない。

## 移行の進捗と残件（2026-11-13）

- 比較用2系統のNixビルドと現行製品のビルドを確認した。固定版にはCEF終了修正を明示パッチとして追加し、通常Web・ポップアップの正常終了と固定Web fixtureの修正前後の画像一致を確認した。
- 現行C++製品の合成fixtureは期待画素に一致して正常終了する。Web初期プロパティ通知、Scene→Web→Sceneの切替、欠落HTMLの切替拒否も検証済み。固定版の既知の画素差は記録し、画像・解像度・正常終了は必須としている。
- 実Steam壁紙は静的Scene・動的Scene・Video・Webの4素材で時系列比較を実施。文字の上下反転を修正し、静的Sceneはdotfiles基準と25フレームが一致した。動的Sceneと動画は3系統で継続した動きを確認。Webは現行だけが描画・動作し、初期プロパティ未対応の旧基準版は黒画面になるため一致比較はできない。再生位相・乱数は未制御で、入力・音声連動と実GPU／Waylandはこの比較に含まない。条件と結果は [fixtureの説明](../../tests/rewrite/README.md) に記録する。
- 2026-11-12取得のOpen Issue 254件を評価し、再現性で17件を採用、237件を除外した。2026-11-13に、KDEを必須環境に含めないユーザー判断により #370 を除外し、現在は採用16件・除外238件。元評価・採用理由と今回の除外理由は保存済み。#370 の除外は修正完了と数えない。評価・採用は修正完了やローカル再現済みを意味しない。Rust本体はP2基盤の実装に着手しており、製品の統合性能測定は未実施。
- #659 の台帳を現行コードに合わせた。mainloop は最大32回の非ブロッキング反復へ変更済みだが、fragsize は100ms、maxlength は合計7.6秒相当の設定が残る。現行の遅延・backlogは未検証で、P2の採用対象を維持する。
- dotfiles は b016d7d1 を固定し、P0 比較用の本体基準は a0ddce5。5パッチを現行コードへ統合し、既修正の vec2 padding、particle placeholder、画像サイズ保持を維持した。原パッチから修正した点はテキストの座標・回転方向、インデックスのアップロード先、全レイヤー非表示時の姿勢、最終スキンパスの色の二重適用。実 GPU の画素比較は残る。
- README の要件一覧を実装に合わせ、KissFFT、D-Bus、FreeType を記載した。ディストリビューション別の導入コマンドは引き続き検証が必要。
- ルート CMake の最低要件を同梱 glslang に合わせて3.22.1へ更新した。
- 2026-11-13 の限定試験で Rust の Xwayland/EGL 接続を確認し、共有 GL の準備側同期と CEF PCM 経由ゲインを選定し、往復シェーダー変換・共有メモリ転送の初期実装を維持した。資源予算・キュー・履歴と画素差・性能閾値は受け入れ条件に固定した。実測値と設計上の上限は区別して記載する。
- 残る実証は Rust 非同期準備中の旧壁紙、CEFの正式AV同期と統合時の二重出力防止、共有メモリ・GPUI・合成を含む転送、製品切替時間、実モニター切断と耐久試験。試作の成功を P2／P5 の完了扱いにしない。Vulkan は今回の必須要件に含めない。

## P0 — 完了判定（2026-11-13）

保存証拠の監査により、P0の完了条件を充足したと判定する。ローカル証拠 `.cache/rewrite/p0-closure-{current,upstream,dotfiles}/` の固定比較2系統と現行の各6 fixtureについて、保存BMP全18枚のハッシュが記録と一致し、既存の正常終了記録を確認した。採用16件・除外238件の分類、根拠と割当も整合している。

今回は再ビルド・再実行ではない。比較バイナリの記録上のNix storeパスは現存せず、次の検証で必要になった時点で固定packageから復元する。基準版の既知の画素差は残り、この判定はP2の製品互換性合格を意味しない。P1全体の完了判定は保留したまま、P2基盤の実装に着手する。

## P1 — C++ 依存整理と C ABI

**実装状況（2026-11-13）** — `RenderContext` のアプリ／出力ドライバー依存と描画用グローバル時刻を除去し、設定とフレーム値を分離した。CLI と C ABI は同じ `CScene` とアセット構築処理を使う。[シーン C ABI v1](../SCENE_ABI.md) に生成・更新・描画・リサイズ・プロパティ・停止・破棄・エラー取得とホストの GL 所有権を定義した。メディア通知は更新呼出中に同期処理し、非同期取得側のキューと世代選別はホストが担う。音声・購読・シェーダー等の寿命管理も整理した。C ABI の契約・描画・生成失敗後の再生成と音声再生／再接続の4テスト、CLI の4つの Scene fixture（27画素サンプル）が通過した。CLIはP2のScene分離前のバイナリ・共有ライブラリ・素材のハッシュを照合して再検証済み（ローカル証拠 `.cache/rewrite/p1-cli-current/summary.json`）。描画検証は Xvfb／llvmpipe、音声は SDL のファイル出力と隔離した PulseAudio を使用し、音声処理は ASan／UBSan でも検証した。

SceneScript の `Date` とタイマーは生成時からホストのフレーム時計を参照する。Wayland の経過時間も単調時計へ統一した。QuickJS オブジェクトの参照管理とプロパティビルダーの静的登録を修正した。拡充前には契約・描画・メディア・時計・寿命管理・sanitizer・音声の関連8テストがXvfb／llvmpipeで成功し、GPUのXwayland・ネイティブWaylandでも描画・メディア・寿命管理の各3テストが成功した。寿命管理試験は従来の5ケースに粒子・音声・音声取得後の生成失敗を加えた8ケースをwarmup後に各16回実行し、粒子の既知画素、SDLの実callbackによる非ゼロPCM、失敗直後の正常音声生成、SDLデバイスとFFmpeg入力のopen／close、SDL close後100msのcallback停止、購読・GLの解放を検査した。限定sanitizer計装も粒子・音声処理へ拡充した。

ローカル証拠 `.cache/rewrite/p1-lifecycle-completion/` では、Xvfb／llvmpipeの通常版・ASan／UBSan／LSan版が2/2、RTX 4070のXwayland・ネイティブWaylandの通常版が各1/1成功した。当初のWayland sanitizer実行では480 bytes／4 allocationsが残った。レビュー修正後は音声open失敗直後・巻戻し前のSDL device非ゼロ／既存FFmpeg入力1件を各版17回すべてで確認した。正常入力を除いた負対照は失敗し、通常版・sanitizer版2/2は成功、独立再レビューも完了した（`REVIEW-FOLLOWUP.md`、`review-green.log`）。PSS増加の内訳とドライバー内部のGPU資源も未検証であり、自前資源の解放成功をプロセス全体の回収証拠とはしない。

GLFW上流の6行の修正をbackportし、Waylandの192 bytes/windowを解消した。Nix評価でdefault／testsのみ修正版を使い、固定比較2系統は元版を維持することを確認した。既存lifecycle実行ファイルへの修正版差替えでは残留が480から288 bytes／2 allocationsへ減ったが、LSanは不合格のままである。今回の実lifecycleのleak-check直前には、生存するFontconfig設定が288 bytesを所有することをGDBで確認し、256＋32 bytesのアドレスが後続のLSan報告と一致した。相対offsetによる所有関係をLSanが追えないことを確認したが、外部資源を明示回収した証拠ではなく、LSan不合格は維持する。観測の限界・証拠・再現手順は[ローカル調査記録](../../.cache/rewrite/p1-wayland-lifetime/RESULTS.md)に保持する。

2026-11-28 に現行の `liblegacy-scene.so` で寿命試験を再検証した。アルバムアート URL を渡してメタデータと画像の両方の通知を発生させ、停止・破棄後に購読、音声入力、Scene の GL オブジェクトがそれぞれ0になることを確認した。非表示の FBO 試験では GLFW のクライアント装飾を無効にした。隔離 Wayland／llvmpipe に接続した ASan／UBSan 計装の試験ホストは、LSan の報告なしで終了した。同じ実行ファイルで装飾を有効にした対照では、Fontconfig の288 bytesが再現した。装飾を使うホストで共有設定を安全に明示回収できる終了順は未確認。[寿命試験](../../.cache/rewrite/p1-fontconfig-followup/scene-wayland-sanitized.log) · [装飾ありの対照](../../.cache/rewrite/p1-fontconfig-followup/scene-wayland-libdecor-control.log)

RTX 4070／NVIDIA 620.73.04 の隔離 Wayland でも8ケースのウォームアップと各16反復が通過した。計装なしの試験ホストの PSS はウォームアップ後の最初の観測から終了直前まで `136,779 → 139,822 KiB`、範囲は `134,918–142,492 KiB`。`nvidia-smi pmon` のプロセス別 FB は19標本で `6–7 MB` だった。描画は非表示 FBO で行い、実デスクトップでの長時間推移は引き続き確認対象とする。[ログ](../../.cache/rewrite/p1-fontconfig-followup/scene-wayland-gpu.log) · [GPU 標本](../../.cache/rewrite/p1-fontconfig-followup/scene-wayland-gpu-pmon.tsv)

専用 hotplug ホストの人工イベント列と実 Wayland の preflight で、期待画素と GL 資源・EGL コンテキストの解放を確認した。[準備試験](../../.cache/rewrite/p1-hotplug-integration/tests.log) · [物理切断の結果](#画面外撮影物理切断互換性の検証2026-11-16)

独立レビューで、ABI のプロパティ入力検証、共通の16進色解析、アルバムアート解除後の描画候補保持を修正した。現在の ABI は GLEW の共有状態に合わせ、同時に生存するセッションを同じ GL コンテキストに限定する。P2 では C++ セッションを同じ描画コンテキストに限定したまま、独立した GL ローダーを使う準備用共有コンテキストと完成済みプログラムの受渡しを追加する。GLEW と準備側の関数・機能判定の干渉を防ぐ。現行 ABI の同一描画コンテキスト制約の撤廃は必須ではない。

### P1 完了判定（2026-11-28）

隔離 Wayland の寿命試験と実 GPU での反復結果を根拠に、C ABI の停止・破棄後の callback と自前資源の回収を確認し、P1 を完了と判定した。装飾ありの Fontconfig の明示回収はフォローアップに移す。実デスクトップでの長時間稼働時の PSS と GPU メモリは、製品の耐久試験で引き続き確認する。[フォローアップと耐久試験](../plan/session/TODO.md)

## P2 — 基盤の実装（2026-11-13）

Scene ABIを `liblegacy-scene.so` へ分離し、旧CLIも同じライブラリを共有リンクする構成にした。CEF・旧アプリ・出力ドライバーの分離を実装し、Xvfb／llvmpipeでABI4試験とlinkage検査が5/5成功した。ELFでも禁止依存・旧アプリ等のシンボルがないことを確認した。旧CLIはfactory単独compileとソース分割・定義の検査までで、全体の最終link／実行、実GPU、新Nix全体buildはこの単位では未検証。SceneのMP4／動画TEXに必要な `GLPlayer`／`MemoryStreamProtocol` とlibmpv依存は暫定保持し、Rust mediaからの動画texture供給への移管を残す。完全なlibmpv分離は未達である（[ローカル実装記録](../../.cache/rewrite/p2-legacy-scene/RESULTS.md)、同ディレクトリの `tests.log`・ELFログ）。

Nixの通常CLI／tests配置probeでは、既存ABI契約テストとSceneライブラリのコピーをautoPatchelfで修復し、両配置で起動に成功した。これは実製品のNix build・最終store出力の検証ではない（ローカル証拠 `.cache/rewrite/p2-native-nix/RESULTS.md`）。

Rust app入力は旧argparseの短縮オプション連結互換まで実装し、22テスト・clippy・formatと独立レビューが完了した（`.cache/rewrite/p2-app-inputs/RESULTS.md`）。protocolはwire／framing等の基盤24テストに、`DetailsOmitted`の追加1テストを合わせて計25件を確認した。追加時のresults試験7件は既存6件の再実行を含むため重複加算しない。protocolのclippy／format成功はdaemon client変更前の基盤時点の結果である（`.cache/rewrite/protocol/RESULTS.md`、`20-details-green.log`）。

runtime操作台帳は再送・取消・有限履歴とlive完了通知の分離を実装し、レビュー修正を確認した。22テスト・clippy・formatが成功した（`.cache/rewrite/p2-runtime-ledger/validation.md`、`live-tests.log`）。daemonから入力変換・台帳を利用する境界は追加したが、この単位時点では実rendererは未接続であり、後述の制御統合による保存検証も製品の実再生・撮影の合格とはしない。

legacy-scene FFIは15テスト・clippyが成功し、CのABI layout／signature oracleとの照合とcallback異常のScene単位隔離を独立レビューで確認した。実GLでの成功Sceneの生成・描画経路はこの単位では未検証（[ローカルFFI記録](../../.cache/rewrite/p2-legacy-ffi/RESULTS.md)）。

platformはNiri／Xwayland・RTX 4070の実windowで128×80へのresize・描画・readback、共有programの赤20/20一致、初回準備中2フレーム・再準備中の旧赤4フレーム継続、16回のprepare／releaseを確認した。root workspaceのlocked test・clippy・formatと独立レビュー修正の確認も完了した。一出力に限定した検証で、cache・永続worker・Scene／GLEW接続・Wayland native・統合性能／耐久・実モニター切断は未検証（[ローカルplatform記録](../../.cache/rewrite/p2-platform-xwayland/RESULTS.md)）。

daemon／共通clientは実Unix socketと隔離子プロセスでdaemon 15/15・client 3/3、対象clippyが成功し、独立security再レビューも完了した。この単位では製品の実処理は未接続で、変更操作は受付前に明示拒否した。後続のプロパティ一覧接続は下記を参照。異UIDの実接続、再生処理のterminal配送、desktop終了時の回収は未検証（[ローカルdaemon記録](../../.cache/rewrite/p2-daemon/RESULTS.md)）。

settingsはatomic保存・世代管理・容量境界を実装し、最終24テストと追加の容量境界1件、計25件を確認した。対象clippy／formatと独立レビューも完了した。daemon／rendererへの接続と実電源断は未検証であり、保存API単体の成功を製品の設定追従・描画反映の合格とはしない（[ローカルsettings記録](../../.cache/rewrite/p2-settings/validation.md)）。

native CPU planのstage1はGLなしの解析・variant列挙を実装し、限定8テストと同期経路への74 stage source一致、独立レビューを確認した。後続のnative CPU変換・借用attachは下記stage2で追加し、Rust CPU cacheは後述の準備単位で実装し、GPU／runtime接続は残る。既存asset全量読込・TEX decode全体の容量保証は含まない（[ローカルplan記録](../../.cache/rewrite/p2-scene-plan/RESULTS.md)）。

Rustの実GL Scene診断は不要なclipboard連携を診断内で抑止した最終ログで、RTX 4070／Niri／Xwayland上の同期Scene生成・描画・resize・停止・破棄、生成失敗後の回復、共有glow workerとの併用、MPV経由resolver callbackを確認し、独立レビューも完了した。対象2crateの通常24テスト・clippy／formatも成功。これは同期比較経路の限定検証で、非同期attach／cache・製品性能・外部GPU資源回収の合格ではない。製品GLPlayerのclipboard抑止も未対応（[ローカル実GL記録](../../.cache/rewrite/p2-rust-scene-gl/RESULTS.md)）。

mediaは固定libmpvの非同期操作FIFO、容量制限付き準備pool・cancel、保持済み初回frameの検出、異常時回収を実装し、12 unit testsと実GL描画・停止、対象clippy／format、独立レビューを確認した。準備中の旧描画継続も限定実証したが、app／runtime・旧C++動画textureへの接続、実音声PCM・A/V同期・性能／耐久は未検証（[ローカルmedia記録](../../.cache/rewrite/p2-media-mpv/RESULTS.md)）。

Wayland platformは独立最終レビューを通過し、実niriの3出力に作成した自前surfaceで共有program・resize・readback／present・資源回収と新世代での再openを限定実証した。実GPU上の故障注入2件と、模擬compositorでの出力追加・削除も検証した。物理切断・実driver障害・runtime統合・性能／耐久は未検証であり、人工イベントや自前surfaceのcloseを実機hotplugの合格とはしない（[ローカルWayland記録](../../.cache/rewrite/p2-platform-wayland/RESULTS.md)、同ディレクトリの `live-final.log`・`live-failure-cleanup.log`）。

transitionは制御時刻・制御backendによる35試験、routingは出力／span所有・回収待ちの11試験が成功し、それぞれ独立レビューを確認した。実backend・router・保存との統合、実映像／音声の300ms同期・性能／耐久は未検証（[transition記録](../../.cache/rewrite/p2-transition/RESULT.md)、[routing記録](../../.cache/rewrite/p2-routing/RESULTS.md)）。

Rust appのNix packageは固定store source snapshotに対してx86_64でapp限定build・37試験・制御CLI smokeが成功した。両archの固定baselineは不変で、aarch64は評価のみ。並行更新中のcheckout全体やrenderer／mediaのbuildを検証したものではなく、daemonの正常終了時回収も未検証（[ローカルRust Nix記録](../../.cache/rewrite/p2-rust-nix/RESULTS.md)）。

native stage2はCPU変換・program-set検証・完成program借用attachを実装し、独立再レビューを通過した。限定11/11試験はattachのみ `LP_PERF=no_rast_linear` を設定したllvmpipe条件下の結果である。既定llvmpipeは旧同期経路も同じ誤画素を示し、未解消として残す。NVIDIA／Xwaylandでは同設定なしでuniformの赤64→32、二Scene分離・片方停止後の描画とScene shader経路のcompile／link／wait=0を確認した。このnative単位ではRust接続を検証しておらず、後述のbinding追加後も製品cache／scheduler・動画TEXの接続、広範囲画素比較・性能／耐久は未検証（[stage2記録](../../.cache/rewrite/p2-scene-attach/RESULTS.md)、[契約記録](../../.cache/rewrite/p2-scene-attach/CONTRACT.md)）。

Rust staged FFIはplan／convert／program-set／attachとprogram leaseの借用寿命を実装し、通常23試験・対象clippy／format、独立レビューを確認した。optional GPU診断は実NVIDIA／Xwaylandでplanの消費前後の失敗、二Scene分離・uniform更新・host program寿命、native compile／link／wait=0を確認した。診断のGPU準備は同一context上であり、共有worker・製品cache統合の証拠ではない（[staged FFI記録](../../.cache/rewrite/p2-staged-ffi/RESULTS.md)）。

Rust CPU準備はworker・有界scheduler・共有CPU cache・directory flock付きdisk cache・typed PlanHandoffを実装し、scene限定45試験とstaged限定7試験、対象clippy／format、親独立レビューの修正再確認が完了した。取消／世代失効・使用参照と予算の保持・回収を検証したが、予算は計上対象payloadに限りnative asset heap全体を保証しない。CPU準備と共有GPU workerの接続は後述のowned Sceneで限定検証済みだが、製品runtime接続は未合格（[CPU準備記録](../../.cache/rewrite/p2-cpu-preparation/RESULTS.md)）。

CPU cleanupは `Ticket::discard`／`PreparedScene::discard` の要求固有receiptを追加し、scheduler25件・preparation11件と親レビューを確認した。共有Budget総量ではなく当該要求の所有物回収で完了を判定する。backendのReleased通知への実接続は未検証（[cleanup receipt記録](../../.cache/rewrite/p2-scene-cleanup-receipt/RESULTS.md)）。

GPU program cacheは通常32試験・実Xwayland3試験・Xwayland／Waylandの実GL回帰9件と親独立レビューを確認した。同キー共有・lease・取消・LRU・世代失効を検証したが、この単位時点では無音owned Scene adapterまでの接続で、daemon製品接続とプロセス全体の予算配分は未完了だった。program容量はsource bytesによる推定で、driver内部容量の実測ではない（[GPU cache記録](../../.cache/rewrite/p2-gpu-cache/RESULTS.md)）。共通 `resources` のBudget／Reservationは6試験が成功し、sceneは再公開shimへ移した。この単位時点では同じBudgetの製品への実注入はnamespace統合で進行中だった。後続の単一出力Scene製品接続とScene範囲の予算注入は下記のとおり限定検証済みだが、runtime全体への注入は未完了で、native heap／PSS全体の上限保証ではない（[共有予算記録](../../.cache/rewrite/p2-resource-budget/RESULTS.md)）。

CLI lifecycleは現checkoutで限定16試験と対象clippyが成功し、対応する受付・完了・結果照会を検証した。この単位時点では通常Runは未接続で、実PropertyQueries worker処理中のCtrl+Cも未検証（[CLI記録](../../.cache/rewrite/p2-cli-client/RESULTS.md)）。

プロパティ一覧は通常CLI→daemonへ接続し、server-issued scopeの下でAccepted→CompletedとResult再照会を使う。app専用14件・worker5件・protocol28件と各対象Clippyが成功し、親最終レビューを完了した。隔離した同時2CLIがdaemon1個を共有し、設定file hash不変・outputs／sessions空・観測時GPU／audio device FDなしを確認した。project／common assetsはディレクトリまたは直接PKGを受け付け、探索順はproject directory→scene.pkg→gifscene.pkg→common assets→caller cwd。30秒は協調取消の開始期限であり、blocked filesystem syscallの強制中断はしない。色 `255, 0, 0` のalphaは旧C++の0に対してRustは1となる既知差を残す。この単位時点では通常Run・window・screenshotは未接続で、script／描画／音声や#733全経路の合格には含めない（[一覧接続記録](../../.cache/rewrite/p2-property-query/RESULTS.md)）。

Scene session audio gain APIはstaged attachの起動前gain 0、同期createの既定1、generation／owner threadと有限値検査、muteを実装した。実SDL disk callbackのPCMとRust限定4 checks、独立レビューで確認した。追加の初期化／device open失敗注入では、音声要求済みstaged attachの失敗・cleanupとdeviceなしsetterの拒否、直後の正常回復を検証した。同期create／旧CLIの無音フォールバックは維持する。この単位時点ではRustの300ms統合は未接続。後続Scene gain接続後も正式AV同期・実device・個別stream／scriptvolumeは未完了（[Scene音声記録](../../.cache/rewrite/p2-scene-audio-gain/RESULTS.md)）。

後続の音声cadence修正は公開ABI structを変えず、stagedの要求／取得specとSDL互換callbackを512framesにし、同期create／旧CLIは4096を維持した。専用DSOのnative試験1件が3.82秒で成功し、gain／mute、無音中を含むPCM消費、stop／destroy後のcallback停止、初期化・open失敗時の回収を確認した。48kHzの512frames＝10.67msはPCM長であり、実device latencyの保証ではない。gain反映試験はcallback gateとPCM在庫を制御しており、自由走行時刻の測定と区別する。実AV同期・製品フェード・負荷／耐久は未検証、個別volume／scriptvolumeも未実装。下記SceneBackendの約85ms callback観測とNix checkpointは旧DSO時点の記録であり、新DSOで再試験した結果ではない（[cadence記録](../../.cache/rewrite/p2-scene-audio-cadence/RESULTS.md)）。

managed Scene audioの追加ABIは既存optionsのサイズ・版を維持し、mainへの同期proxyによるopen paused→構築→start、close quiescence後の破棄をnative単位で検証した。専用DSOで新契約／lifecycleと既存gain／attachの限定4試験が成功した。旧音声有効SDL経路との併用は禁止し、close失敗等は解放済みとせずabortする。callbackには既存SDL_MixAudioFormatと消費済みbuffer解放が残り、固定版F32 mixerだけのSDL独占契約例外は一次根拠と依存レビューで確認済みだが、SDL全般の呼出許可ではない。この単位時点ではapp vtable adapter／main統合は未接続で、実AV・性能・製品フェードの合格には含めない（[managed audio記録](../../.cache/rewrite/p2-scene-managed-audio/RESULTS.md)、[ABI契約](../SCENE_ABI.md#ホスト管理の音声bridge)）。

managed Rust FFIは公開型／関数とowned attach wrapperまで実装し、限定17件・対象Clippy／formatが成功、親レビューを完了した。実native DSO＋fake vtableで寿命と失敗回収を確認したが、callback並行実行や実deviceは対象外。既存staged描画診断の赤値143（期待191）は変更前Rustでも同じDSOで再現し、原因未確定・未解決として保持する。media serviceとのapp vtable adapter／main接続の成功には数えない（[managed FFI記録](../../.cache/rewrite/p2-managed-audio-ffi/RESULTS.md)）。

後続のScene音声製品接続はdaemon mainのAudioRuntimeとcontrol worker、managed bridge／ReadyPlanを接続し、音声client未注入の全実行境界で音声有効要求を拒否する。OwnerLostとclosure終了を分け、実終了までpumpとsingleton lockを維持する。限定daemon19／playback6／property14／Scene純3／threaded13、scheduler25、nested niri Scene8件と対象Clippyが成功した。保存Playingのmetadata照会でもSDL init／attach／renderは0だった（[Scene音声接続記録](../../.cache/rewrite/p2-scene-audio-integration/RESULTS.md)）。

隔離nested niri＋private Pulseの実CLIでfull／half（RMS比約0.500071）、別のaudio-disabled Scene、Scene切替、次device open失敗とtone取得後native構築失敗時の旧画素・PCM・saved保持、Stop回収と同daemon再Selectを確認した。成功attach5件は全てmanaged、失敗2件、旧attach0件。SDL init／open／start／pause／closeはmainで実行し、400ms close注入中のStatusは約57.3msだった。`--silent`はdeviceを開かない別Scene選択で、稼働deviceへのmute検証ではない。一度の応答を性能合格とせず、正式AV・実speaker・hotplug・耐久は未検証。試験後のSIGTERMでは終了せずSIGKILLを要したため、この単位時点ではSIGTERM正常shutdownも未合格だった。過去の無音限定proofを置き換えず、製品全体の受け入れには数えない。

後続のdaemon SIGTERM／SIGINT対応はlistenerを先に閉じ、control／owner回収中もmain audio pumpとsingleton lockを維持し、OwnerLostを終了失敗へ伝える。最終binaryでquery-only TERM、音声中TERM／INT、Stop後TERM、close遅延中TERM再送の5条件がexit0となり、Scene／device回収・surface撤去・終了後再bindを確認した。専用fixtureでは終了エラー後も回収してexit1、handler／mask復元を確認した。過去のSIGKILL必要という履歴は保持する。この単位時点ではSettings／metadata／propertyの全worker joinは未実装だった。pending saveは既存の結果不明契約に従う。保存bytes不変は操作完了後の静止条件に限る。初回callback数0の失敗は根因未確定で、start後2秒待機を加えた最終成功と区別する。実daemon起動遅延中signal・GPU個別削除・正式AV／耐久等は未検証（[signal記録](../../.cache/rewrite/p2-daemon-signals/RESULTS.md)、[native5条件](../../.cache/rewrite/p2-daemon-signals/native/RESULTS.md)）。

後続のSettings worker lifetime修正は停止要求→描画shutdown→worker joinを接続し、Dropでも開始済みI/Oの自然完了までsingletonを保持する。専用worker3件、実flockを使うServer明示終了／Dropと再起動後BootChanged、daemon19／signals2／playback6／threaded13件、対象Clippy／formatが成功した。metadata／property全workerのjoinではなく、保存取消・結果復元・終了時間上限を保証しない。関連control回帰はext4で45成功・3失敗・5ignoredの未合格を保持する。変更前対照でも2件再現しwatchは単独成功、tmpfsでは48成功・5ignoredだったが、別条件での成功はext4合格を代替しない。失敗時I/Oは未捕捉で原因未確定。後続fixture改善は次段落のとおり（[Settings終了記録](../../.cache/rewrite/p2-settings-worker-shutdown/RESULTS.md)）。

後続の制御fixture同期化はmanual clockとrequest frontierの進行待ちで操作競合試験の実時間依存を除き、共有checkoutのext4でcontrol48成功・5ignored、daemon19／signals2／playback6、設定worker3件と対象Clippy／formatが成功した。本番Clock・watch100ms・fade300msと操作結果のassertionは維持し、性能閾値を緩めた合格ではない。frontierはdirectory fsync完了の証明ではなく、進行停止・最終結果の3秒guardも残る。前単位のext4失敗は履歴として保持し、この通常実行では故障注入を要する5件はignoredのまま（[fixture同期化記録](../../.cache/rewrite/p2-control-fixture-synchronization/RESULTS.md)）。

後続の保存障害注入はSettings lifetime／時計同期変更後の同一binaryで、通常実行のignored5件をexact指定で各1件実行し、すべて成功した。directory fsyncのEIOとreadback妨害に対し、durability unknownの通知、Prepare抑止、readback回復、自己保存と外部更新の区別を確認した。harnessは対象名・1 passed／0 failed・exit0を検査する。過去のignored記録は維持し、実電源断・storage故障・kernel writeback・クラッシュ耐久の合格には数えない。製品source変更なし（[保存障害注入記録](../../.cache/rewrite/p2-durability-faults/RESULTS.md)）。

owned Scene adapterはnative CPU準備→共有GPU worker→CPU program-set検証→owned attachを無音で接続し、40描画とswap（初回6、レビュー修正後3）、native compile／link／wait=0を確認した。swapはcompositor表示完了の計測ではない。取消・世代失効と全batch公開前のrollbackでFBO 10生成／10削除を確認し、親レビュー3指摘を修正した。metadata／programの共通予算接続は下記の追補で検証済みだが、この単位時点ではdaemon製品backend・全体予算注入・音声は未接続（[owned Scene記録](../../.cache/rewrite/p2-owned-scene/RESULTS.md)）。

後続の固定catalog・単一出力SceneBackendは実socket→fade→保存・失敗回復・stopまで接続した。新backend4件、既存owned Scene回帰、対象Clippyが成功し、GLerrorのScene別帰属・同tick壁時計・destroy後のGLerror残留を修正して親再レビューを完了した。実niri小surfaceで端点／中間画素差0、SDL disk callbackで同tick gain反映を確認した。従来の無音adapter単体より進んだ限定実証だが、この単位時点では通常CLI Runや任意入力には未接続（[SceneBackend記録](../../.cache/rewrite/p2-scene-backend/RESULTS.md)）。

フェード測定はpresent成功フレームの描画前tickによる赤端点→青端点の時刻差であり、swap時刻差や実display timingではない。322.21／324.65msの上限超過を含み、300msの受け入れは未達。音声回のowner tick最大164.37ms、返信を受信できたStatus往復最大175.06msを観測したが正式標本条件を満たさず、未返信probeも集計外。実device・AV同期・制御応答／性能は未合格で、制御通信の分離は後続の限定transport検証まで進んだ。

ThreadedBackendは最大2slotと予約Stop枠、両セッションのatomic batch、16イベント＋未送信1件のtransportを実装した。native操作・破棄を同じ描画所有threadに置き、shutdown receiptは所有closure全体の終了を待つ。fatal owner／poisoned EGLでは新規保存の派生を抑止してServerを終端し、次bootで旧Pendingを結果不明とする。喪失前に送信済み／競合した保存の取消保証ではない。親レビュー修正後の直列実行はcontrol46件・daemon15件・threaded12件（子process入口1件を含む）、対象Clippy／formatが成功。別実行のniri 64×64 Scene owner試験1件も成功し、closure終了後の追跡CPU／GPU予算は0だった。旧DSO・音声無効の限定試験であり、通常Run・物理hotplug・正式AV／性能は未完了（[threaded記録](../../.cache/rewrite/p2-threaded-backend/RESULTS.md)）。

同単位の並列controlは44成功・2失敗で、直列成功を並列安定性の証拠にはしない。既存Sceneソケット試験も4件中3成功・1失敗、失敗ケースは単独再実行でも失敗した。中間mixのpresent=falseはframe gate待ちとframe failureを区別できず、原因未確定。present成功間隔約0.87秒／1.00秒は診断上の観測値であり、実機環境の阻害と断定しない。これらの不合格は保持する。

この単位時点では通常CLI Runは明示単一screen-root・silent・30fps等の対応optionに限定してSceneへ接続した。非対応optionは受付前拒否し、metadata-only queryでは描画ownerを起動しない。初回Prepareでownerを遅延生成し、最新の観測済み予算を注入してScene準備／描画で共有する。Resume、初期化失敗後の再試行、初回空frame／opacity0のpresent抑止、最後のStop後のsurface撤去を実装した。最終ソース＋新managed-audio DSOで直列119件（ignored11件）と実niri小surface試験2件、対象Clippy／formatが成功した。この試験では新DSOでも旧attach・無音経路を使用した。通常CLI→daemonのLoadFailed→Stop・停止保存も確認し、親最終レビューを完了した。この単位時点では通常CLIの実表示・保存成功・CLI離脱後の継続の通し受け入れは未合格だった。既存socketの `no presented transition frames` は同単位の最終変更後未再実行で、後続の隔離検証と実desktop未解消は次段落のとおり。並列setupの1失敗も後の直列成功と分けて保持する。開始済みownerへの予算動的更新・disk cache注入は未接続で、共有予算はScene範囲に限る（[CLI Scene記録](../../.cache/rewrite/p2-cli-scene/RESULTS.md)）。

後続の隔離nested niriではScene関連8件と通常CLIの無音・30fps・単一出力の通し検証が成功した。Select／保存、赤→青、CLI退出後の描画継続、破損素材時の旧画素／saved保持、Stop後surface撤去・描画停止、同boot再Selectを確認した。製品コード・既存assertionは変更していない。実desktopではframe callback待ち854.049／993.384msが中間mixのpresentを妨げた直接証拠を得たが、具体的な遮蔽／scanout条件は未確定で失敗は未解消。隔離試験の325.152msも描画前時刻差で300ms±16.67msを超え、正式AV／性能は未合格。外側timeout後のcleanup注入は起動済みquery-only専用daemonの回収・冪等性まで成功し、起動競合・強制終了時の正常shutdownは未検証（[present切り分け・隔離CLI記録](../../.cache/rewrite/p2-scene-present/RESULTS.md)）。

GPU共通budgetはowned adapterのartifact／reflection保持容量を共通CPU台帳へ予約し、失効lease／snapshotの最終Dropまで保持する。programはpendingからliveへ同じ共有GPU予約を移し、Wayland全close／再生成でも注入台帳とローカルCacheLimitsを維持する。実GPU5件・loss注入2件・世代競合2件・40描画／3swap、ローカル上限2件とloss回帰1件を確認し、親再レビューが完了した。旧cache記録のconstructor／予算接続説明はこの追補で更新する。driver量・製品全GPU heap・native asset heapの保証ではなく、daemon全体の予算注入は未完了（[GPU予算記録](../../.cache/rewrite/p2-gpu-budget/RESULTS.md)）。

daemon制御統合は遅延test backend・実SettingsStore・Unix socketで容量admission、保存durabilityと機械可読effect、初期state／read失敗・回復、publication失敗時の `ResyncRequired` を検証した。統合25件＋daemon15件＋protocol限定1件の後、追加・影響範囲9件が成功したが、再実行を含むため合算しない。単画面adapterはAssignmentを480KiBまでとする明示admissionを行い、wireの1MiB上限は変更していない。過大な既存settingsはStatus／Resyncで容量errorを返し、daemonは継続する。対象clippyと独立レビューを確認したが、この単位時点ではwatch／follow／Retry・実backend／router接続は残る（[制御統合記録](../../.cache/rewrite/p2-control-integration/RESULTS.md)）。

CEF専用hostの旧supervisor方式ではSIGKILL後に子孫3件が残り、試験側で回収した（[旧記録](../../.cache/rewrite/p2-web-host/RESULTS.md)）。最新方式はdirect clone3のPIDFDとUSER／PID／MOUNT namespaceでinitを直接所有し、旧outer方式を置き換えた。実CEF9件・wrapper12件＋mixed procfs拒否1件・起動6段階の親死亡を検証し、security指摘とSession Drop順序修正の親レビューが完了した。保持Frameの画像予約は返却まで残ることも確認した。全命令間raceの保証や完全なsecurity sandboxではなく、この単位時点では音声sink・GPU・host pathの製品接続は未完了だった。後続の限定製品接続は下記のとおりで、runtime全体への同一Budget注入・耐久は引き続き未完了（[namespace統合記録](../../.cache/rewrite/p2-cef-namespace-integration/RESULTS.md)）。

CEF PCMは48kHz・stereo・480frame（10ms）×16slotの有界転送を実装し、v2 handshakeでPCM FDを渡す。CEF初期化前から通常音声出力を抑止し、最終CAS版では実CEFの画像3保持／resize／返却／stopとPCM保持／stop／Dropが各1件成功、隔離録音6.132秒の非zeroは0だった。最終Web unit26件と対象Clippyも成功した。120packet・overflow・suspend／resumeの試験はv1時点の証拠であり、v2最終版の再実行には含めない（[PCM転送記録](../../.cache/rewrite/p2-cef-pcm-transport/RESULTS.md)）。

画像・PCMは共有領域から親所有snapshotへコピーし、追加予算を最終Dropまで保持する。異常な子の上書きに対する不変性と、slot返却時の所有権違反の検出・予算回収を検証した。画像256MiB上限は維持し、1080p共有slot18枚とsnapshot18枚の同時保持は約284.8MiBとなるため拒否する。コピー後の性能、CEFの正式300ms AVフェード、耐久は未完了であり、隔離録音の無音を製品全体の二重出力防止の合格にはしない。

CEF→SDL音声出力の限定proofではprivate PulseAudio sinkへ実CEF音声を出し、最終録音でhalf／full 440／439Hz、RMS比0.5000876、開始前・gain0・mute・stop後の評価窓は全て0、追跡予算の回収を確認した。この旧Web専用owner方式はSDL3の非atomic refcountとSDL2互換device表の共有競合P1により承認を保留した。後続main serviceの結果とは別runの履歴であり、製品OS音声sink接続・実AV／フェードの完了には数えない（[音声出力proof・P1記録](../../.cache/rewrite/p2-cef-audio-output/RESULTS.md)）。

後続main SDL serviceはunsafeな唯一main ownerとclient要求方式へ変更し、旧Web専用SDL競合P1を単独API範囲で解消した。callback lock内はdetachだけ、資源回収はlock外とし、service6件・Web10件・公開API1件、専用dummy／driver失敗／実CEF試験が成功して親再レビューを完了した。新録音のRMS比は0.500107363、無音4窓は0、22,714 native操作はmainで実行し、終了時device／要求枠／CPU予約は0。underflow1088framesを観測しており、性能・連続性は未合格。固定版F32純mixerのみの例外は依存レビュー済み。この単位時点ではgeneric paused APIも未実装だった。後続のgeneric APIは下記のとおりで、この単位時点ではapp vtable adapter・製品main接続が未完了で、Scene／Webの同時本番接続は当時未承認だった（[main service記録](../../.cache/rewrite/p2-cef-audio-output/main-service/RESULTS.md)）。

generic paused deviceはopen-paused／start／消費型closeを追加し、callbackを最大512framesへ分割する。service12件・Web10件・取得spec7ケース、dummy混在・未回収Dropのabort試験が成功した。無音genericと実CEF Webのprivate Pulse混在録音は最大2 logical device、RMS比0.4998945181、無音4窓0、終了device／要求枠／CPU予約0を確認した。underflow224framesは性能合格に数えず、generic有声音の加算は未検証。親レビュー・録音再集計を完了したが、この単位時点ではapp／Scene実接続は未完了。後続接続後も正式AV／性能は未合格（[paused device記録](../../.cache/rewrite/p2-audio-paused-device/RESULTS.md)）。

Web playback workerはCEF起動・画像取得・描画と独立したPCM排出・単入力sink・停止回収まで実装し、worker12件・公開9件とSession／reaper／PCMの関連試験、対象Clippy／formatが成功した。最終固定ソースの実CEF＋private Pulseでは通常・main pump停止・driver失敗の3条件が成功。保持Frame返却後の完了、別Session保持中の個別回収、画像未取得中のPCM排出、stream世代再接続、failureと回収完了の区別を確認した。通常録音のhalf／full比は0.4998740636、評価した無音窓は0、終了時FD4→4・CPU／profile／device／要求枠0。瞬時flushや性能の保証ではなく、この単位時点では製品app接続・GL uploadも未完了だった。正式AV／性能・耐久は引き続き未完了（[worker記録](../../.cache/rewrite/p2-web-playback/RESULTS.md)、[最終3条件](../../.cache/rewrite/p2-web-playback/live/verified/RESULTS.md)）。

Web host固定パスはビルド時 `LWE_WEB_HOST` として同archのNix packageから渡す配線を評価した段階。この配線単位ではRust側消費と実app closure／起動ELFの確認は未完了だった。後続の埋込・起動確認は下記のとおりだが、Nix app closure buildは未検証で、旧app checkpointの成功を転用しない（[Nix配線記録](../../.cache/rewrite/p2-web-path-nix/RESULTS.md)）。

後続Web製品接続は単一出力・30fps・既存option制約の下でapp／GL upload・Scene共通CPU／GPU台帳へ接続した。通常CLIの同一bootでScene→指定entry Web→音声Web→Scene→Stop→Web再Select→Stopが成功し、失敗時の旧表示／saved維持、静的Web／Stopの無音、SDL open5／close5のmain実行とCEF子孫消滅を確認した。固定LWE_WEB_HOSTのbinary埋込と子孫exe一致も確認済みだが、Nix app closure buildは未検証。Web propertyは未接続（[Web製品記録](../../.cache/rewrite/p2-web-product/RESULTS.md)）。

停止後FD37は短期のWeb再選択2回で番号・link targetとも増加なし。初期6からの増分31は描画基盤と整合する分類までで、各所有者・必要性は未証明のため漏れゼロとはしない。GPU alpha試験の成分許容差1も正式画素差0の合格ではない。この単位の録音は定常窓のみで、後続の全区間観測は下記のとおり。正式AV／性能・耐久は未合格（[CLI最終記録](../../.cache/rewrite/p2-web-product/live/final/RESULTS.md)、[FD調査](../../.cache/rewrite/p2-web-product/live/fd-check/RESULTS.md)、[GPU限定試験](../../.cache/rewrite/p2-web-product/gpu/RESULTS.md)）。

後続Web AV単位は既定30fpsを維持して60fpsを接続し、この単位時点ではSceneと音声stream観測済みWebのReadyに初回非空callback完了を加えた。WebではPCM未消費のcallbackでも成立する条件だった。opt-in提示計測の時刻はnestedの `wp_presentation` feedbackから得ており、EGL swap完了時刻・物理画面提示時刻とは区別する。全区間録音を伴う観測では、nested中心1画素のexact端点3回が約316.598／311.021／311.010msで固定範囲内だった。ただし全画素・物理提示・性能の合格ではない。Scene→Webの同一音声窓で定常振幅比の和の不足を約0.265／0.261観測し、捕捉先頭の欠落量・絶対時刻は未確定、正式AV全体は未合格。Cancel／Stop／host異常／SDL失敗後の回復も限定確認した。旧invalid録音は時間証拠に使わず保持し、新たな音声必須policyは採用していない（[Web AV記録](../../.cache/rewrite/p2-web-av/RESULTS.md)、[全区間観測](../../.cache/rewrite/p2-web-av/live/RESULTS.md)）。

後続Web音声単位では初期ゲイン公開→検証済みPCM投入→SDL handler登録の順に変更した。観測済みstreamのReadyは1 frame以上のPCMを消費したcallbackの完了で成立し、無音PCMやミュート時も含む。NoStreamを維持し、固定待機や音声必須policyは追加していない。対象Rust試験28件が成功した。opt-in traceではCEF→Rustの先頭16 packetのmetadataとFNV-1a非暗号checksumが一致し、先頭4 packetはCEF時点で全ゼロだった（[Web音声の検証記録](../../.cache/rewrite/p2-web-audio-causal/RESULTS.md)、[sink修正と試験](../../.cache/rewrite/p2-web-audio-causal/sink/RESULTS.md)）。

音源生成後の描画マーカー取得から捕捉パラメータ通知までは56.124msで、生成から通知までの下限にあたる。専用Pulseでの単独Web起動ではobserverを外してもcallback完了数1の状態を約1,255.787ms観測し、ring満杯で111 packetを破棄した。SDL／Pulse境界の原因、捕捉前に失われた正確なsample数、物理出力時刻は未確定。別ビルドでの原因切り分けであり、先行AV測定の判定と製品受け入れは未合格のまま（[観測結果](../../.cache/rewrite/p2-web-audio-causal/RESULTS.md)）。

追加のSDL／Pulse境界試験では、CEFなしの専用null sinkで最初の2回のcallback間に1.672秒の空白を観測した。初回writeは約6µsで成功し、次のPulse要求まで約1.670秒あった。null sinkの `norewinds=1` と、モニターの最初のPCMフレームを待つ条件でそれぞれ空白が短縮した。各条件は1回の試行で、Pulseサーバー内部の根本原因は未確定（[境界試験](../../.cache/rewrite/p2-web-audio-causal/boundary/RESULTS.md)）。

元runと再試験は各1試行。同じWebバイナリ・host・fixtureで、試験側のモニター準備待ちだけを変えた再試験では、先行の初回callback間隔1.245秒・ring満杯による109パケット破棄に対し、全callbackの最大間隔は10.812ms、同破棄は0件だった。underflowは704フレーム、最終適用ゲインは1で、専用プロセス・デバイス・予算の回収を確認した。workerのGraceful／終了コード0とは別に、最終PCM状態の `close_errors=1` はCEFへの終了要求後、捕捉中に届いたソケット切断通知だった。旧3試行も各1件で、全4試行で通知後に捕捉停止を確認した。今回の最終稼働statusから通知まで約2.721秒かかった理由は未確定。製品のSDL設定・Ready・ring容量は従来どおりで、通常の音声デバイスでの連続性と製品AVの受け入れは未確認（[再試験の集計](../../.cache/rewrite/p2-web-audio-causal/boundary/run.web-ready.13TEBl/analysis.json)、[終了通知の照合](../../.cache/rewrite/p2-web-audio-causal/boundary/RESULTS.md)）。

独立 `web-host` Nix packageはPCM v2導入前のfiltered source snapshotでx86_64 build、protocol5件と実CEF3件が成功し、観測したinit／worker／CEF子孫の実ELFがstore成果物と一致した。親レビュー済みだが、aarch64は評価のみ、未trackedファイルを含む通常Git flake入口は未検証。後続v2の結果は次段落を参照。この単位時点では製品host path解決・GPUは未接続で、耐久も未検証（[Web host Nix記録](../../.cache/rewrite/p2-web-host-nix/RESULTS.md)）。

PCM v2の固定snapshotもx86_64のweb-host単体Nix buildとstore ELFでのprotocol13件、実CEF画像保持／resize／stop 1件・PCM保持／stop／Drop 1件が成功し、親レビューを完了した。隔離録音2.115秒は非zero0。Rust probeは既存最終版バイナリの固定コピーで、Rust再buildではない。aarch64は評価のみ、この単位では実音声sink・fade・製品host path統合・性能／耐久は未検証（[v2 Nix追補](../../.cache/rewrite/p2-web-host-nix/v2/RESULTS.md)）。

ownedVideoの描画thread上のMPV内部compile／linkは10／5・2／1と観測され、compileゼロは未達。別のsoftware経路は境界・GPU画素試験を確認したが、他負荷を隔離した正式測定は未実施で、製品採用は保留。固定入力のdirect／PBO比較54組と端点12件は差0だったが、過去liveの1LSB差の原因は未確定。先行の3入力＋preview予備測定はtotal p95=13.956ms、transfer p95／p99=9.851／12.321ms、fade=322.222msで規定超過し、FD／PSSの基準値復帰も未証明。正式測定・採用は保留し、閾値を維持する（[SW proof記録](../../.cache/rewrite/p2-mpv-sw-proof/RESULTS.md)、[preview測定](../../.cache/rewrite/p2-mpv-sw-proof/pbo-preview-study/RESULTS.md)、[固定入力比較](../../.cache/rewrite/p2-mpv-sw-proof/precision-study/RESULTS.md)）。

SW ringの追加予備試験は全10条件でpublication p95が基準未達となり、採用不可のまま。固定pair 0のpreview36件は差0だが、模擬readerは先頭1byteのみを読み、native frame drop・実IPC・present・FD／PSS復帰は未確認。親performance再レビューは測定の妥当性の確認であり、性能合格ではない。正式な静穏枠測定を残す（[ring記録](../../.cache/rewrite/p2-mpv-sw-proof/ring-study/RESULTS.md)）。

Videoの後続cache内proofは固定libmpv 0.41.0のshader missを既存共有準備contextへ委譲し、paused静止動画の初回／resizeでstockと全画素一致する候補を得た。描画threadのcompile／link／両status問合せは0／0／0／0、workerは16／8／16／8だった。ただし不一致Readyを再試行しており、全Readyの正当性は未証明。AV・300ms切替・固定総予算・失敗回収は未検証で、worker失敗時にprogram回収が残る場合もある。製品採用は保留し、旧libmpv描画thread compileやSW方式の失敗を合格へ変更しない（[非同期Video方式proof](../../.cache/rewrite/p2-video-async-proof/RESULTS.md)）。

後続Video v3は、v2の15byte・差1の不一致を同期direct対照でも再現した後、stockと同じ中間出力経路を維持し、paused初回／resize各8Completeで全画素一致した。Completeは画素一致を判定条件にせず、不一致は再試行で隠さない。描画compile／link／両statusの4入口は0、CPU17件成功。最終cleanup補強版で初回／resize・実GLキー置換回収を再確認した。実compile失敗／cancelの2条件は補強前の保存版の証拠で、最終版の再実測ではない。v1の一候補一致とv2失敗は保持する。v3試作時点では再生中frame・AV／300ms・共有予算／ProgramLease・製品回収は未接続／未検証で、実ContextLostも未誘発（[Video v2／v3記録](../../.cache/rewrite/p2-video-async-proof/V2_RESULTS.md)）。

後続の製品向けVideoアダプターには、共有プログラムの借用lease、共通CPU／GPU予算、非同期の要求処理と再生時計、停止後の回収を接続した。CPUはApp 4件・platform 12件・native 5件とmedia関連の限定試験が成功。隔離nested niriの無音単一出力では、固定色の2世代で再生開始後2秒間にComplete画像を39／37回提出し、resizeと予算・lease・ストリーム回収を確認した。実desktop複数出力試験は不合格。この固定色試験が測ったのはComplete画像の提出回数。異なるフレームの進行は次の連番試験で確認した。AV／300ms切替、性能、ドライバー内部を含む総容量、SceneBackend／projectへの製品配線は未完了（[再開後の検証](../../.cache/rewrite/p2-video-integration/RESUME.md)、[証拠索引](../../.cache/rewrite/p2-video-integration/REVIEW-EVIDENCE.md)、[接続契約](../../.cache/rewrite/p2-video-integration/BACKEND.md)）。

無音・単一出力の連番Video試験では、リサイズ後にPTS差が診断条件の150msを超えた旧試行を保存した。同じ試験バイナリとfixtureでlibmpvを期限処理の修正版へ差し替えると、2世代の再生開始後2秒間で新規フレーム番号が37／36件進み、swap成功時点の最大PTS差は44／43msだった。resize前後の進行と停止後の回収も確認した。150msは事前に定めた診断条件。実desktop複数出力は不合格のままで、製品配線・AV／300ms切替・性能の受け入れは未完了（[連番Videoの検証記録](../../.cache/rewrite/p2-video-integration/numbered/RESULTS.md)）。

Rust Nixのnative依存追補は固定snapshotで通常package checkが未実装API参照により失敗した。同じsnapshotの検証用 `doCheck=false` 成果物ではELF／RUNPATH／closure・loader・制御smokeを確認したが、通常package合格の代用にはしない（[Nix追補記録](../../.cache/rewrite/p2-rust-nix/native-followup/RESULTS.md)）。

Scene DSOのNix packageは固定snapshotのx86_64単体build、配置header／DSOのC契約・gain拒否smoke、ELF／RUNPATH／closure確認が成功した。後続の固定checkpointではfixture7ファイルを明示的にsource filterへ追加し、doCheckを保持したx86_64のapp限定build／通常checkが129成功・0失敗・12ignored（成功にはcompile-fail doctest4件を含む）。実ELFのScene依存・RUNPATH／closureと、LD_LIBRARY_PATH／LD_PRELOADを解除したhelp起動も確認し、親レビューを完了した。aarch64は評価のみ。途中のthreaded実装を含む固定checkpointの結果であり、現liveや後続native変更、実GPU／音声動作、通常Git flakeの合格を示さない（[Scene Nix記録](../../.cache/rewrite/p2-scene-nix/RESULTS.md)、[app checkpoint](../../.cache/rewrite/p2-scene-nix/app-checkpoint/RESULTS.md)）。

follow／RetryはV2 `saved_requests` と同一flock／rename下のreceiptでローカル保存と外部更新を区別した。66件それぞれの成功を複数回に分けて確認したが、当時のgroupは35成功・11timeoutで、その不合格記録を保持する。fsyncが3秒超となる一例を確認したものの、全timeoutの原因は確定していない（[follow／Retry記録](../../.cache/rewrite/p2-follow-retry/RESULTS.md)）。後続のplayback Box化追補では限定136試験とstrict Clippyが成功し、その内訳のcontrol46件＋daemon15件は今回group実行で通過した。別pipeline harnessは初回timeout後、同じ閾値の単独再実行で成功したが原因未確定であり、全経路の安定合格とはしない（[playback追補](../../.cache/rewrite/p2-playback-contract/RESULTS.md)）。Scene backendと通常CLIの無音単一出力は隔離nested niriで通し成功したが、必須環境全体の受け入れは未合格。CEF namespaceとScene gainの限定検証は上記のとおり。GPU共通budgetのowned adapter局所接続は検証済みだが、daemon全体予算注入・Video音声接続と正式なplayback受け入れは未完了であり、製品合格に含めない。製品統合も継続中。実施できない検証は理由・必要環境・再開条件を記録して後続実装へ進むが、未検証を受け入れ合格にはしない。P1の実モニター検証等の未完了条件を持ち越し、P2全体の受け入れ完了とは扱わない。

### P2 — 通常CLIの単一出力Video接続（2026-11-14）

固定libmpv 0.41.0と共有GPUプログラム準備を単一出力の通常CLIに接続した。動画ファイルはプロジェクトのディレクトリ内から開き、共有CPU予算を確保してから読む。初回フレームを準備する間は無音とし、最終ゲインの適用確認と画面への提出を操作完了の条件にした。初回フレームの待機上限を30秒とした。

隔離nested niriで、無音と音声付きの連番動画を通常CLIから選択した。Scene→Video→Scene、連番の進行、破損動画を拒否した後の旧動画の進行、停止後のsurface回収を確認した。音声付き試験は旧CLIと同じ0〜128の音量指定で上限128を使った。private PulseAudioでアプリのsink入力が1本、停止後は0本で、録音した200ms区間の最大RMSは0.0884だった。Backendの限定試験では動画再生中に所有者を破棄し、CPU／GPU予算が0に戻ることを確認した。Sceneソケット試験も同じ隔離環境で成功し、中間の合成フレームを16回swapした。描画tickの区間は310.30msで、物理提示時刻や音声との同期は測定していない。実desktopでの既存の失敗記録は維持する。

Videoの入力試験2件、カタログ4件、libmpvの音量・停止と制御キュー3件、対象バイナリの型検査が通過した。既存のScene準備試験はグループ実行で一時的な `Busy` により失敗し、単独再実行では成功した。通常Nixパッケージ、WebとVideo間の実切替、音声付き壁紙どうしのクロスフェード、実desktop複数出力・物理hotplug、正式性能と耐久試験は未検証（[ローカルログ](../../.cache/rewrite/p2-video-cli/)）。

### P2 — 通常CLIの3画面独立・span再生（2026-11-14）

実機niriのDP-2、HDMI-A-1、90度回転したDP-1で、通常CLIからScene・Video・Webを別々に選択し、Web・Scene・Videoへ切り替えた。独立セッション3件を停止後、同じデーモンで3画面のspanをScene→Video→Webの順に選択した。各spanは1セッションで、4920×1920のキャンバスから各画面の領域を出力した。各切替で3出力へのswap提出を記録し、停止後に試験前のniriレイヤー構成へ戻った。物理提示時刻、画素互換性、実音声はこの試験では測定していない。

独立とspanは同じ描画スレッド、EGL描画コンテキスト、CPU／GPU予算を共有する。この時点では独立再生からspanへの切替に各出力の停止が必要だった。稼働中の両方向の再割当と部分分割は[後続の検証](#p2--リリース前の追加検証2026-11-28)に記す。この試験時点では実機hotplug、通常Nixパッケージ、正式AV・性能と耐久試験も未検証だった。[ローカル検証ログ](../../.cache/rewrite/p2-multi-output/final-live.log)

## P3 — 入力基盤（2026-11-13）

[Wallpaper Engine との互換性調査](COMPATIBILITY.md)に、公開仕様と現行コードの照合で見つけた差と追加検証の候補を記す。

この節の既存 C++ 比較値は、Linux 版の既存挙動との差の検出に使う。MDL 入力14件、パペット頂点評価30件（後続の逆再生・加算・非表示の対照を含め34件）、Scene フレーム評価29件の比較はこの範囲に入る。Linux の合成 fixture は画像サイズやエフェクトと変形の組み合わせを限定検証している。親付き Text はこの時点で10点中5点が一致し、後続の出力方向修正で10点が一致した。Wallpaper Engine 本体との画素互換は未検証。今後は対象ビルドの本体解析から期待値を導き、手計算 fixture と実素材で Rust を照合する（[MDL fixture の由来](../../crates/scene/tests/fixtures/input_mdl/README.md)、[パペット評価記録](../../.cache/rewrite/p3-puppet-evaluation/RESULTS.md)、[5パッチの記録](../../.cache/rewrite/p3-patch-pixels/HANDOFF.md)）。

PKG入力は限定20試験、project／property入力は17試験が成功し、親レビューを確認した。現C++ oracleとの一致は自作fixture・対象metadata／propertyの範囲に限る。後続のCLIプロパティ一覧には接続済みだが、#733のscriptproperties→script全経路、Scene AST・再生経路接続・旧C++削除は未完了（[PKG記録](../../.cache/rewrite/p3-package-input/RESULTS.md)、[project／property記録](../../.cache/rewrite/p3-project-input/RESULTS.md)）。

TEX入力は限定20試験と現C++ oracleの12素材比較、親レビュー2指摘の修正再確認を完了した。コンテナ・mipmap・LZ4展開・animation metadataの範囲であり、この単位時点ではoptional tex-jsonも未対応だった。後続sidecar候補計算を除き、codec decode／adapter・製品接続・旧C++削除は未完了（[TEX記録](../../.cache/rewrite/p3-tex-input/RESULTS.md)）。

MDL入力は親レビュー修正後の限定16試験と対象Clippy／rustfmtが成功した。C++ oracle 14件（既知versionの12組、変換階層、既存card）の公開mesh／bone／clip fieldsを整数は厳密、floatは許容差 `1e-5 * (1 + abs(expected))` で比較した。flags・name／metadata範囲はC++比較の対象外で、Raw保持・root nameの絶対範囲は別fixtureで確認した。任意rigの意味エラーは診断付きmesh-onlyとし、bounds・取消・予算等のエラーは伝播する。MDLV0017/0019と#626／#669、Scene AST・評価・adapter・旧native削除は未完了で、P3全体の合格とはしない（[MDL記録](../../.cache/rewrite/p3-mdl-input/RESULTS.md)、[既知形式](../formats/rendering/MDL_FILES.md)）。

model入力はRaw JSON→型付きmetadataに限定し、material／puppetは文字列として保持してmaterial／MDLを開かない。親レビュー修正後の10試験・C++ metadata oracle 24ケースと対象Clippy／formatが成功した。有限hexfloatを含む文字列成分の完全読取と数値範囲を検証し、危険なC++ castや部分変換は再現せず拒否する。bare JSON `-0`はRustでは負のfloatゼロ、C++では正の整数ゼロとなる既知差がある。Scene AST・native adapter・製品接続・旧parser削除は未完了（[model入力記録](../../.cache/rewrite/p3-model-input/RESULTS.md)）。

Scene settings入力はRawSceneSettings→Camera／General／UserSettingに限定し、値・参照名／条件・script／scriptpropertiesを保持する。親レビュー修正後の13試験、C++ oracle一致30ケース、対象Clippy／formatが成功した。#733の日付書式はStringとして保持し、完全な数値の2〜4成分列だけをVecへ変換する入力修正を実装した。`NaN date`／`date NaN`等の混在列も順序によらずStringとなる。これら旧C++との意図的な差は一致ケースと別記している。実Project binding・JS／評価／描画、AST objects・native adapter・製品接続・旧parser削除は未完了で、#733全経路の完了には数えない（[Scene settings記録](../../.cache/rewrite/p3-scene-settings/RESULTS.md)）。

Object／Sound入力はbounded JSON上の共通Object metadata・kind判定の優先順・未評価UserSettingとSound payloadまで実装した。親レビュー後のObject8件＋既存Scene settings13件、実C++ oracle一致35ケース、対象Clippy／formatが成功し、既知差7ケースは一致対象と分けて保持する。UserSetting変換を共有するが、この単位時点ではvisual派生はkind判定のみで、後続Text／Image／Particle入力を除き、Light／Shapeは分類・共通metadataのみ。Scene AST・階層／評価・native adapter・製品接続やIssueの完了には数えない（[Object／Sound記録](../../.cache/rewrite/p3-object-input/RESULTS.md)）。

Text入力はRawObjectでTextが選択された場合だけTextPayloadを検証し、未評価のsetting・color・size・padding・alignmentと共通scale／visibleを保持する。Text6件を含む回帰58試験、実C++ oracle一致37ケース、対象Clippy／formatが成功し、親レビューを完了した。既知差10ケースは一致集合と分離し、Rust期待を検証する。font解決・レイアウト／描画・JS評価・property binding・Scene全AST・native adapter・製品接続は対象外で、#733の完了には数えない（[Text入力記録](../../.cache/rewrite/p3-text-input/RESULTS.md)）。

Image入力は未評価ImagePayloadまで実装し、Image8件を含む回帰45試験・C++ oracle一致24ケース・対象Clippy／formatが成功した。sizeはUserSettingを保持し、初期size投影はbinding後の値ではない。model／effectは未解決参照、instance textureは解決後の先頭material passへの条件付き追加候補で、適用済みではない。oracleのmodel／effect loadはstubであり、実asset解決・評価・Scene全AST・native adapter・描画・製品接続やIssue完了を示さない（[Image入力記録](../../.cache/rewrite/p3-image-input/RESULTS.md)）。

Material入力はRawMaterial→metadataとしてpass順序・描画モード・shader／texture参照・combo・未評価constantを保持し、assetは開かない。Material9件を含む関連54試験、対象Clippy／format、Material oracle24件（成功18・双方拒否6）とImage oracle24件の照合が成功した。既知差10件は別枠で保持する。Imageとのprivate pass変換共有は既存公開型・規則を維持し、このmetadata単位は参照を開かず、後続JSON resolverとは別の境界。texture解決、binding、shader compile・描画・native adapter・製品接続は未実装（[Material入力記録](../../.cache/rewrite/p3-material-input/RESULTS.md)）。

後続P3入力統合はEffectの未解決material参照・pass route／bind／FBO宣言、Particle定義、SceneInput集約、TEX sidecarの更新候補を追加した。RawSceneは一度のbounded JSON parseからsettings／objectを集約し、選択されたParticle inlineを同じReadBudgetで型化する。先行wrapper／Scene単位のinline Raw未検証は当時の境界であり、現在は追加parse・二重課金なしで定義を検証する。sidecarは先頭sequenceから指定texture寸法への候補を計算するだけで、探索・既存Texへの適用は未接続（[入力統合記録](../../.cache/rewrite/p3-input-integration/RESULTS.md)）。

最終統合は関連114試験・11種類のoracle再生成／照合・対象Clippy／formatが成功し、親レビューを完了した。比較は各oracleの出力範囲に限り、stubは外部参照先の妥当性を証明しない。この入力集約単位では外部model／effect／material／child参照も未解決で、後続JSON resolverは下記のとおり。入力集約／resolver単体は親関係を解決しない。後続の独立SceneHierarchyは親IDの欠損・自己参照・循環を検査済みだが、製品接続と依存ID／FBO bindの解決は未完了。UserSettingは未評価で、simulation・native adapter・描画・製品接続は未完了。SceneInputを解決済みScene ASTやP3／Issue全体の合格とは扱わない。

独立Scene JSON resolverはDirectory／PKGをproject→scene.pkg→gifscene.pkg→common→任意callerの順で検索し、Image Model→Material、Effect→pass Material、Particle外部／inline定義→Materialを解決する。参照はマウントのルート相対、同名・同型文書は一度読み共有する。文書／参照／読取上限と取消を検査し、読取済みJSONを二重課金しない。instance texture候補は入力に残し共有Materialへ適用しない。関連189試験・C++ graph13比較・source oracle8比較、対象Clippy／formatが成功した。Particle欠損時のstrict error3件はC++続行との差として別枠（[resolver記録](../../.cache/rewrite/p3-scene-resolver/RESULTS.md)、[読み取り元](../../.cache/rewrite/p3-asset-sources/RESULTS.md)）。

Raw入力単体は引き続き参照を開かない。後続のpuppet MDL対応を除き、resolverも子Particle・Effect dependencies・TEX／shader／font／sound、親関係・評価・native adapter・app描画接続はこのresolverの対象外で、後続の独立階層評価を含めても解決済みScene全体やP3合格を示さない。

通常 CLI の Scene 準備は Rust が解析した PKG 索引を native の素材検索と Rust の既定 TEX 読込で共有する。処理中に元のファイル名が消えても、native は Rust が保持する記述子から位置指定で読む。隔離 niri で PKG 内のシェーダー・インクルード・TEX の画素を確認した。読み取り用の open は通常素材で2回から1回、シェーダー既定 TEX がある場合は3回から1回になった。未加工の Workshop 3212731906 の再生・撮影・停止も確認した。従来の同期 ABI の PKG 読み込みは残る。[変更前](../../.cache/rewrite/p3-pkg-runtime/red.log) · [通常 CLI](../../.cache/rewrite/p3-pkg-runtime/green.log) · [ABI 契約](../../.cache/rewrite/p3-pkg-runtime/native-package-contract.log) · [実素材](../../.cache/rewrite/p3-pkg-runtime/workshop.log)

後続resolverはModelのpuppet参照から既知形式MDLのCPU mesh／bone／clipを読み、同じ論理名をモデル間で共有する。Imageごとのanimation layerは未評価のまま保持し、読取バイトを二重課金しない。関連196試験・対象Clippy／format、実ImagePlan::loadImagePuppet／PuppetParserとの6一致、既存graph13比較回帰が成功した。C++が空meshで続行する空名・欠損・破損の3件はRustのstrict errorと分けて記録する。この単位時点では階層評価も未対応だった。このresolver単位ではadapter・製品接続も未対応だった。MDLV0017/0019・TEX・子Particleは未完了で、RawModel単体の非読込契約は変わらない（[puppet asset記録](../../.cache/rewrite/p3-puppet-assets/RESULTS.md)）。

独立SceneHierarchyは親IDと処理順を確定し、呼出側がproperty／script処理後に確定したsnapshotから親子変換と祖先AND可視性を返す。専用9件を含む関連205試験・対象Clippy／formatと、C++変換6ケース／9snapshot比較が成功した。祖先ANDは現C++の自身のみの可視性とは意図的に異なり、別期待値で検証する。Raw入力／resolver自体は評価しない。この独立評価単位ではnative adapterとapp描画接続は未対応だった。property／script評価のRust移行、別変換を使うParticle描画、#731全体は未完了（[階層評価記録](../../.cache/rewrite/p3-hierarchy-evaluation/RESULTS.md)）。

独立CPU puppet／frame評価は呼出側が確定したローカル値・layer・時刻から、親子変換・継承可視性・Imageのスキニング済み頂点を集約する。関連217試験・対象Clippy／formatが成功し、C++ puppet30ケース、Scene集約29ケースを比較した。集約はScene ABIに合わせ負時刻を除外する。有限値・出力合算上限・Scene識別子／世代・取消を検査し、全件成功後だけ所有結果を返す。部分結果や公開順制御は提供しない。Raw／resolver自体は未評価で、この独立評価単位にはproperty／scriptの入力確定時点・native adapter・app接続・Particle描画を含めなかった。#731全体は未完了（[frame評価記録](../../.cache/rewrite/p3-frame-evaluation/RESULTS.md)、[puppet評価記録](../../.cache/rewrite/p3-puppet-evaluation/RESULTS.md)）。

後続の native 評価接続では、App の準備ワーカーが Rust 評価器を作り、描画スレッドで初回描画前に登録する。C++ script 反映後の入力から親子変換・Image／Text の継承可視性・Image のパペット頂点を評価し、Text 専用 script による変更だけ同一フレーム内で再評価する。登録時は保持済み MDL ダイジェストと頂点数を照合する。追跡する準備データには固定232 MiBを予約し、空きが足りなければ小規模 Scene でも拒否する。準備後は保持データと描画時作業領域の見積もりへ縮小する。この予約は全ヒープの測定値や上限ではない。

Scene のCPU関連227試験とApp project 12試験が成功した。RTX 4070の実機Xwayland専用FBOで評価失敗と次フレームの回復、Text の revision、MDL削除後の登録と外部poseの画素を確認した。修正後のllvmpipe試験は約3秒で成功。隔離nested niriの単一出力ではApp実描画1件が0.42秒で成功し、継承可視性の画素と停止後の追跡CPU／GPU予算0を確認した。Imageのジオメトリ／FBO寸法とTextの初期フォントサイズは旧初期変換に依存する。Particle評価、C++ SceneScript、TEX経路も残る。本番3出力・AV・性能・P3全体は未合格（[接続と検証の記録](../../.cache/rewrite/p3-native-evaluation/RESULTS.md)、[ABI契約](../SCENE_ABI.md#rust-フレーム評価器の登録)）。

後続の初回ポーズ修正では、Image生成時の旧スキニングを除き、Rust評価器を登録したSceneは初回可視描画から外部ポーズを転送する。旧同期経路の静的メッシュは初回可視描画で1回だけ計算・転送する。Xvfb／llvmpipeのRedは生成時の旧スキニングを検出して4秒で失敗し、Greenは外部評価時の旧スキニング0回と両経路の画素を確認して3秒で成功した。CPUのpacket／ABI契約2件と独立レビューも通過。先行のXwayland成功は前の差分の記録で、今回の差分は実機未再試験。MDLV0017の静的モデルと0019の骨格を調査したが、該当Issueの素材は未確認で、受理形式とIssueの判定は従来どおり（[初回ポーズ記録](../../.cache/rewrite/p3-puppet-first-pose/RESULTS.md)、[MDL調査](../../.cache/rewrite/p3-puppet-first-pose/MDL-EVIDENCE.md)）。

後続の既知MDLメッシュ移管では、AppがRust評価器と同じMDLからLWMP v1を作り、native CPU計画が元ファイルを再読込せずにUV・インデックスを取り込む。描画には外部評価ポーズを要求する。パケットはキュー上限に含め、CPU計画の作成直後にパケットとその予約を解放する。回帰試験では修正前のshader変換中に空LWMP分の32バイトが残ることを検出し、修正後は変換前に返却されることを確認した（[予約寿命の追補](../../.cache/rewrite/p3-mesh-assets/LIFETIME-FOLLOWUP.md)）。nativeメッシュの見積もり予約はplanからセッションへ引き継ぎ、停止・破棄時に返す。固定232 MiBの準備枠は維持する。予約は追跡対象の見積もりで、全ヒープやRSSの測定とは区別する。

Rust encoder／評価24件、native契約2件、Rust/C ABIレイアウト2件、scheduler27件、App準備13件が成功した。Appの初回並列試験は取消fixtureの待機期限で失敗し、同期方法の修正後に並列13件が通った。MDL削除後に描画パスを生成できたのはCPU計画試験。別の隔離nested niri描画1件は0.60秒で成功し、画素と停止後の追跡CPU／GPU予算0を確認した。旧CLI、nativeのJSON／TEX処理と初期変換、MDLV0017／0019の対応は残る（[メッシュ移管の検証記録](../../.cache/rewrite/p3-mesh-assets/RESULTS.md)）。

5パッチのうちeffect-before-skinは、AV診断無効の通常SceneBackendを専用nested niriで検証した。各ケースの同一フレーム内で元位置x80と外側x128は背景色、移動先x104／119はmirrorありで青緑、mirrorを外した対照で橙だった。並行実装の途中状態での初回ビルド失敗を保持し、最終試験は1.48秒で成功。停止後の追跡CPU／GPU予算0と専用プロセス回収を確認した。全画素比較、他4パッチの全挙動、daemon／CLI経由、本番3出力は別途検証が必要（[effect-before-skinの検証記録](../../.cache/rewrite/p3-effect-before-skin/RESULTS.md)）。

### MDLV0017／0019 の Rust 読込と評価（2026-11-14）

本体調査に基づき、単一メッシュの属性マスク `0x0000000f` と `0x0180000f`、MDLS0002／MDLA0005の観測済みレイアウトをRustに追加した。ハッシュを固定したローカルSteam素材3件で、付属cameraの692頂点・1,671インデックス、後髪モデルの1骨・1クリップ（121キー）、soraの8骨・2クリップ（各トラック61キー）を確認した。後髪とsoraでは既存評価器で各クリップの0秒と0.5秒の頂点位置が変化した。合成fixtureでは既知の平行移動を半フレームで評価し、3頂点を手計算値と照合した。

MDL入力20件（ローカル素材試験1件を含む）、パペット評価6件、パペット参照解決6件、メッシュパケット3件、App準備1件が通過した。合成fixtureで短い骨格・クリップと未知の非ゼロ件数の拒否を確認した。追加属性、未知の末尾レコード、0017のアニメーション付き報告素材、本体との画素比較は未検証。旧C++同期パーサーの対応範囲は従来どおり。[MDL形式](../formats/rendering/MDL_FILES.md) · [ローカル試験ログ](../../.cache/rewrite/p3-mdl-17-19/final.log)

隔離nested niriで、同じパペットを持つ合成MDLV0021とMDLV0019を通常CLIから切り替えた。両方の撮影PNGが同じSHA-256になり、0019のアニメーションレイヤーを隠すと中央画素が背景色から期待のテクスチャ色に変わった。描画回帰試験では各切替の中央画素、停止通知、終了後のCPU／GPU予算0を確認した。Workshopの2素材はRustの参照解決と評価器構築が成功し、通常CLIでは後段のGLSL変換で失敗した。soraはフラグメントの `#if`、後髪素材は頂点の `#endif` が拒否された。[CLI試験](../../.cache/rewrite/p3-mdl-cli/live.log) · [描画回帰](../../.cache/rewrite/p3-mdl-cli/backend.log) · [実素材の診断](../../.cache/rewrite/p3-mdl-cli/steam-daemon.log)

### P3 の互換性回帰と実素材（2026-11-14）

ローカルの Steam 共通アセットと Workshop の Scene PKG で MDL 67件を確認した。MDLV0017 は骨を持たない付属 camera の1件。Workshop 4素材の MDLV0019 15件はすべて Rust で読み込めた。追加マーカーは `MDAT0001` が2件、`MDLE0002` が9件、`MDMP0001` が0件だった。追加セクションの評価への影響と、アニメーション付き MDLV0017 は未確認。[素材一覧](../../.cache/rewrite/p3-completion/mdl-inventory.log) · [0019 の読込結果](../../.cache/rewrite/p3-completion/mdl-19.log)

未加工の sora（3250881746）では uniform を参照する `#if`、後髪素材（3232289987）では対応する開始指令がない `#endif` で GLSL 変換が止まる。sora は一時コピーのシェーダーで同じ定義を返す両分岐を単一の定義に置き換え、通常CLIから隔離 niri に描画できた。後髪素材は一時コピーで余分な指令を除くと、別のフラグメントで入力変数への代入が拒否された。3233141951 でも対応する開始指令がない頂点シェーダーの `#endif` を確認した。2901582518 は当初 Particle 定義の予算を超えた。[シェーダー診断](../../.cache/rewrite/p3-mdl-cli/dump.log) · [sora の描画結果](../../.cache/rewrite/p3-completion/shader/result.log) · [後髪の追加診断](../../.cache/rewrite/p3-completion/hair/daemon.log) · [3233141951 の診断](../../.cache/rewrite/p3-completion/alternate-shader/steam-daemon.log)

後髪の MDLV0019 を元の PKG からバイト列のまま取り出し、リポジトリの素材を使う最小 Scene に組み込んだ。通常CLIで再生し、160×96に縮小した隔離 niri の画像2枚でアニメーション有効時は477画素が変化し、同レイヤーを隠すと0画素だった。[有効時](../../.cache/rewrite/p3-completion/real-mdl/result.log) · [非表示時](../../.cache/rewrite/p3-completion/real-mdl/hidden.log)

5パッチの限定検証では、パペット評価とレイヤー合成は C++ 比較34ケースと Rust 評価6件、骨メタデータは異なる2骨と後続2クリップの読込を確認した。通常 SceneBackend の FBO を旧 Wayland と同じ出力方向に合わせ、隔離 niri の親付き Text 10点と authored-size 9点が一致した。パペット描画とエフェクト適用後のスキニングも通過した。[CPU 試験](../../.cache/rewrite/p3-completion/patches/build-and-cpu.log) · [骨メタデータ](../../.cache/rewrite/p3-completion/patches/metadata.log) · [画素回帰](../../.cache/rewrite/p3-completion/patches/scene-orientation.log) · [通常CLIの0019回帰](../../.cache/rewrite/p3-completion/cli-0019.log)

MDLS0003 の2骨に異なるメタデータを持たせた試験を `input_mdl` に追加した。各骨の範囲・内容、親 ID、後続2クリップの読込を検証する。隔離 niri の SceneBackend でパペット描画・エフェクト適用順・作者指定の画像サイズと親付き Text の画素試験を再実行した。[Rust 試験](../../.cache/rewrite/p3-typed-bloom/mdl.log) · [描画試験](../../.cache/rewrite/p3-typed-bloom/patches.log)

Rust の TEX sidecar でシーケンスをインデックス指定できるようにし、正の再生時間を持つグリッドのループ位置、速度倍率、補間率を CPU で計算できるようにした。TEX 読込20件とメタデータ8件が通過した。通常描画の TEX 選択と Particle 評価は引き続き C++ が担当する。[TEX 試験](../../.cache/rewrite/p3-completion/tex-green.log)

従来の SceneScript ABI では、Text 専用スクリプトが書き換えた値は、後続 Image では同一フレームの revision 1、描画済みの先行 Image では次フレームに反映されることを、スナップショットと画素で確認した。旧 revision の拒否と次フレームの回復も確認した。後続の回帰では、非表示の Text が初回プロパティ通知から `thisLayer.getAnimation().play()` で停止中のトラックを開始する。フレーム0のイベントと経過時間を確認し、描画中の Text が `thisScene.getLayer().origin` に直接代入しても、先行・後続 Image に同じ順序で反映されることを確認した。[複合 ABI 試験](../../.cache/rewrite/p3-scene-script-revision/native.log)[ABI 試験](../../.cache/rewrite/p3-completion/scene-script.log)

原版 build `26168761` の Wine／Xvfb で、先行・後続のスクリプトが同じレイヤーの位置を読み、中間の Image または Text スクリプトが位置を毎フレーム切り替える fixture を撮影した。先行スクリプトは切り替え前、後続は切り替え後の値を読んだ。先行・後続の書き込み先はどちらも切り替え後の位置に描画された。レイヤー ID を逆順にしても結果は同じで、書き込み元が非表示でも更新された。Linux はレイヤーの記述順で更新し、全更新後のスナップショットを一度評価するよう変更した。隔離 niri の通常 CLI で Image・Text の表示と非表示の4条件が原版の画素パターンと一致した。ABI では再描画や評価エラーの再試行で書き込みを繰り返さないことを確認した。再生中の CLI プロパティ変更でイベントに連動した描画と非ゼロ PCM が出ることも再確認した。同じレイヤー内の順序と原版の音声は下記の fixture で追加検証した。[画素の照合](../../.cache/rewrite/p3-original-script-order/parity.log) · [ABI 回帰](../../.cache/rewrite/p3-original-script-order/final-native.log) · [通常 CLI と PCM](../../.cache/rewrite/p3-original-script-order/final-audio.log)

### SceneScript のプロパティ通知とタイムライン入力（2026-11-14）

原版 build `26168761` では、Image と Text のプロパティスクリプトが名前順に `update` を受けた。JSON のキーを逆順にしても結果は同じだった。初回 `applyUserProperties` と通常タイムラインの `animationEvent` でも同じ順になり、専用 Text の文字列スクリプトは `text` の位置で呼ばれた。Linux は3種類の呼び出しに同じ順序を使う。隔離 niri の通常 CLI で画素を比較し、CLI の再生中プロパティ変更と ABI の回帰試験も通過した。原版での再生中プロパティ変更と Effect スクリプトの並びは未照合。[呼び出し順の照合](../../.cache/rewrite/p3-script-property-order/parity.log) · [ABI 回帰](../../.cache/rewrite/p3-script-property-order/hooks-green.log) · [通常 CLI の PCM 試験](../../.cache/rewrite/p3-script-property-order/final-hooks-audio.log)

原版 build `26168761` のタイムラインイベントで赤マーカーを消し、1 kHz の Sound を開始する fixture を、Wine／Xvfb と専用 PulseAudio sink で2回実行した。タイマーで鳴らした400 Hz とイベントで鳴らした1 kHz は各1回で、開始間隔は両試行とも1.880秒だった。2回目では、赤マーカーが消えた画面を観測してから1 kHz の開始を含む PCM チャンクの受信まで34–45 msだった。X11 の取得間隔と Wine／PulseAudio のバッファを含むホスト側の観測値である。原版と Linux の音声反映時点を同一条件で測る比較は未実施。[原版の画像・PCM 測定](../../.cache/rewrite/p3-original-audio-research/measurements.log)

同一の3レイヤー fixture で、`trigger=1` の通知で緑を表示し、30 FPS の停止トラックのフレーム6で赤を消して1 kHz を1回再生した。隔離 niri の通常 CLI では3回とも、`trigger=0` の赤・無音から、同じセッションで赤＋緑、緑のみへ進み、PulseAudio の録音には各0.450秒の cue が1回だけ入った。CLI 応答から音の開始を含む PCM チャンクの受信までは219–241 ms。赤が消えた観測区間と PCM 受信時刻は重なり、厳密な先後は判定できなかった。原版の Wine ポップアウトで初期値を1にすると、同じ画素遷移と1 kHz の cue が1回出た。再生中に `applyProperties` をポップアウト名指定と全体指定で送った試行は赤・無音のままだった。同じポップアウト名の `closeWallpaper` は作動し、通常の壁紙出力は隔離 X11 で撮影できなかった。原版で再生中に変更が届く条件は未確定。[Linux の3回目の計測](../../.cache/rewrite/p3-live-audio-parity/linux/run-3.log) · [原版の対照と PCM 測定](../../.cache/rewrite/p3-live-audio-parity/original/measurements.log) · [原版 CLI のプロパティ指定](https://help.wallpaperengine.io/en/functionality/cli.html#apply-wallpaper-settings)

通常の SceneScript は QuickJS のモジュールから export を取得する。評価 ABI の試験では、初回の `applyUserProperties` に slider 2件の初期値、後続の通知に変更したキーが入り、等価な値の再指定で通知が発生しないことをスナップショットと画素で確認した。この時点のプロパティ通知は非表示の Text にもフレーム評価前に届いた。Scene の通常CLIで `--set-property` を初期設定に反映した。隔離 niri で既知キーによる位置変更、未知キーの無視、不正値を指定したときの表示維持を画素で確認した。[公式の通知仕様](https://docs.wallpaperengine.io/en/scene/scenescript/reference/event/applyUserProperties.html) · [ABI 試験](../../.cache/rewrite/p3-completion/property-suite.log) · [通常CLIでの上書き](../../.cache/rewrite/p3-cli-properties/green-cli.log) · [描画回帰](../../.cache/rewrite/p3-cli-properties/nested-test.log)

Rust の `UserSetting` にタイムラインの原文を保持し、キー、ハンドル、再生オプション、イベントを必要時に型として読み出せるようにした。Workshop と Steam 付属素材の86件の型変換が成功した。Bézier ハンドルの単位、ループ境界、イベント発火順の照合と通常描画への接続は残る。[実素材の型変換](../../.cache/rewrite/p3-timeline-input/real-assets.log) · [関連試験](../../.cache/rewrite/p3-timeline-input/related.log)

Workshop 2901582518 の Particle 定義が累積 JSON 予算を超えていた。累積計上を文書別の上限検査と同じ字句数ベースにそろえ、既存上限で73オブジェクトの解決と評価準備が通過した。98シェーダーの CPU 変換も成功した。GPU 準備は待ち行列が一時的に満杯の場合、空きを待って残りを投入する。Particle の周回配置では素材が指定した `count: 0` を1として扱い、描画中のゼロ除算を解消した。未加工の素材を通常CLIで隔離 niri に表示し、状態照会と撮影で確認した。明示的な停止でレイヤーが試験前の状態に戻った。[入力試験](../../.cache/rewrite/p3-json-budget/green.log) · [GPU 試験](../../.cache/rewrite/p3-json-budget/gpu-final.log) · [Particle 試験](../../.cache/rewrite/p3-json-budget/particle-fixture-final.log) · [通常CLIでの再生](../../.cache/rewrite/p3-json-budget/unmodified-0019.log)

### 線形タイムラインと画像パス計画（2026-11-14）

ハンドルを無効にした単一再生の `origin` を、親子変換の前に Rust で評価する。未指定の成分と、プロパティ参照を併用する設定は既存の値を使う。受け取った座標が元の静的値と異なる成分もそのまま使う。この時点ではスクリプトを併用する設定も評価対象外で、スナップショットには同値書き込みの情報がなかった。試験では開始、中間、終了後の座標と子の追従を確認した。通常CLIと SceneBackend の隔離 niri 試験では、矩形が開始位置から終了位置へ移動した。Bézier とループは未接続。イベントの接続は次節に記録する。[CPU 試験と通常CLI](../../.cache/rewrite/p3-p4-start/frame-green.log) · [SceneBackend の画素試験](../../.cache/rewrite/p3-p4-start/nested.log)

Rust の画像パス計画は、基底マテリアル、可視エフェクト、copy の順序、パスID、上書き、FBO参照を保持する。既存のパペット素材と複数パスの試験で確認した。通常描画は引き続きC++の計画を使用しており、互換用の生成パスとパペットの最終パスはRust側に残る。[画像パス計画の試験](../../.cache/rewrite/p4-image-plan/related.log)

### 再生中のプロパティ変更と単一タイムラインのイベント（2026-11-14）

通常CLIの `--screen-root OUTPUT --set-property NAME=VALUE` で実行中の Scene を更新する。span は `--screen-span` で全出力を指定する。変更は現在のセッションに適用し、保存設定には書き込まない。隔離 niri でセッション ID が同じまま描画が変わり、不正値を拒否して変更後の画素を維持することを確認した。

ABI fixture は同一フレームで `applyUserProperties`、`animationEvent`、`update`、評価スナップショット、描画の順を確認する。描画処理に入るまでは無音で、イベントによる `play()` の後に非ゼロ PCM が出力された。描画間に飛び越えたイベントは時刻順、同時刻は記述順に配送し、時刻が戻っても再配送しない。隔離 niri でも通常CLIの変更後に矩形が表示され、PCM が出力された。物理画面と音声デバイスの提示時刻は測定していない。[イベント仕様](https://docs.wallpaperengine.io/en/scene/timeline/animationevents.html) · [ABI 試験](../../.cache/rewrite/p3-live-timeline/abi-verified.log) · [通常CLIの検証](../../.cache/rewrite/p3-live-timeline/cli-final.log)

作者指定のタイムラインイベントは、`frame` と `name` を含む JSON オブジェクト全体を `animationEvent` に渡す。Rust の型付き入力もオブジェクト全体を参照できる。入れ子の数値と配列を条件にした ABI fixture と通常 CLI で、プロパティ変更後に矩形と PCM が出力されることを確認した。1フレームで解析する JSON は、通常タイムラインとパペットイベントごとに合計1 MiBに制限する。[Rust 試験](../../.cache/rewrite/p3-live-timeline/authored-payload-rust.log) · [ABI 試験](../../.cache/rewrite/p3-live-timeline/authored-payload-abi-verified.log) · [通常CLIの検証](../../.cache/rewrite/p3-live-timeline/authored-payload-cli.log)

通常 CLI の共通設定では、Rust が LWMP v3 にタイムラインの FPS、再生モード、リンク名、イベントのフレーム番号とペイロードを載せる。C++ はスクリプトへの配送に必要な時刻を組み立てる。ABI fixture で往復時のイベント順、v2 JSON パケット、FPS 0 の拒否を確認した。隔離 niri の通常 CLI では、同一セッションでプロパティを変更し、入れ子のイベント引数による画素変化と非ゼロ PCM を確認した。この時点では型固有の設定とマテリアル定数のタイムラインを C++ が解析した。[ABI 試験](../../.cache/rewrite/p3-typed-timeline/native.log) · [Rust 試験](../../.cache/rewrite/p3-typed-timeline/rust.log) · [通常 CLI](../../.cache/rewrite/p3-typed-timeline/cli.log)

作者指定 Material のパス定数は LWMP v4 で型付き設定として渡す。通常 CLI の fixture 2件で、再生中のプロパティ変更から開始した連動トラックが2パスの画素を変え、イベントを1回配送することを確認した。SceneBackend の fixture では Material を1回だけ開き、プロパティに直接接続した定数の画素も更新された。この時点では Scene 内のパス上書きを C++ が解析した。[Rust 試験](../../.cache/rewrite/p3-typed-material/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-material/native.log) · [通常 CLI](../../.cache/rewrite/p3-typed-material/cli.log) · [プロパティ接続](../../.cache/rewrite/p3-typed-material/property.log)

Scene 内の Image エフェクトは LWMP v5 で可視性とパス上書きを渡す。定数のタイムライン、コンボ、テクスチャのスロットを作者設定から構築する。通常 CLI でプロパティ変更後のイベント1回と2パスの画素、および二段エフェクトの可視性切替後のパペット描画を確認した。[Rust 試験](../../.cache/rewrite/p3-typed-overrides/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-overrides/native.log) · [タイムライン fixture](../../.cache/rewrite/p3-typed-overrides/cli.log) · [エフェクト可視性 fixture](../../.cache/rewrite/p3-typed-overrides/effect-visibility.log)

通常再生の Text は LWMP v6 の型付きデータから生成する。隔離 niri で親の回転と非一様スケールを含む親付き Text の15画素を確認した。通常 CLI では再生中にプロパティを変更し、非表示の Text が日付書式文字列を初期値とスクリプトプロパティの両方で受け取り、イベント順に従って画像と音を更新することを確認した。[Rust 試験](../../.cache/rewrite/p3-typed-text/rust.log) · [親付き Text](../../.cache/rewrite/p3-typed-text/staged.log) · [通常 CLI](../../.cache/rewrite/p3-typed-text/cli.log)

通常 Image の SceneScript も、Rust が文字列と判定した設定値を LWMP の文字列型で受け取る。再生中のプロパティ変更で日付書式と `12 hours` の型・内容を確認し、数値3成分は Vec3 のまま届くことを画素で検証した。旧 ABI の混在文字列の変換は既存契約試験を維持した。[変更前](../../.cache/rewrite/p3-scriptproperties-string-fixture/red.log) · [通常 CLI](../../.cache/rewrite/p3-scriptproperties-string-fixture/green.log) · [Rust 試験](../../.cache/rewrite/p3-typed-setting-strings/rust.log)

Workshop 3212731906 の変換済み shader は、頂点の vec4 に合わせてフラグメントの `v_TexCoord` を広げた結果、vec2 への代入を GPU が拒否していた。無条件の vec4／vec2 宣言ではリンク上の vec4 を保ち、フラグメントの読み取りには XY を使う。通常CLIで XY と ZW の違いが色に出る fixture と、無効な条件分岐の vec4 が有効な vec2 宣言に影響しない対照を確認した。元の壁紙はシェーダーコンパイルを通過し、SceneScript がエフェクト可視性を変える構成の準備で停止する。[通常CLI](../../.cache/rewrite/p3-shader-varying-width-fixture/green.log) · [実素材の診断](../../.cache/rewrite/p3-shader-varying-width/backend-final.log)

初期非表示でも SceneScript が可視性を変える通常の Image エフェクトは準備時にパスを作る。隔離 niri の通常 CLI で、再生中のプロパティ変更を受けた `update(value)` と、タイマーからの `thisObject.visible` の読み書きでパスが追加され、非表示に戻すと元の画素に戻ることを確認した。通常タイムラインのイベントによる描画と PCM 出力も再確認した。未加工の Workshop 3212731906 はエフェクト可視性の準備を通過し、次に Text の評価器登録で停止した。エフェクト可視性トラック固有のイベントは未接続で、実素材でのアルバムアート通知は未検証。[IEffect の仕様](https://docs.wallpaperengine.io/en/scene/scenescript/reference/class/IEffect.html) · [変更前](../../.cache/rewrite/p3-effect-visibility-fixture/red-this-object.log) · [通常 CLI](../../.cache/rewrite/p3-effect-visibility-fixture/cli.log) · [PCM](../../.cache/rewrite/p3-effect-visibility-fixture/timeline-audio.log) · [ABI](../../.cache/rewrite/p3-effect-visibility-fixture/abi.log) · [実素材の診断](../../.cache/rewrite/p3-effect-visibility-fixture/backend.log)

Text のシステムフォントは Fontconfig からファイルと face index を取得し、FreeType で開く。隔離したフォント設定で `systemfont_arial` と埋め込みフォントが同じ F を描画した。未加工の Workshop 3212731906 を隔離 niri の通常 CLI から起動し、160×96 に縮小した2枚の撮影で 15,062 画素の変化と、停止後のレイヤー回収を確認した。[変更前](../../.cache/rewrite/p3-system-font-fixture/red.log) · [通常 CLI](../../.cache/rewrite/p3-system-font-fixture/green.log) · [ABI](../../.cache/rewrite/p3-system-font-fixture/abi.log) · [実素材](../../.cache/rewrite/p3-system-font-fixture/workshop.log)

Text は UTF-8 をコードポイントに変換して FreeType に渡す。通常 CLI で、同じ字形を割り当てた F と「脚」の画素が一致した。システムフォントの検索には初期テキストの文字集合も渡す。未加工の Workshop 3212731906 で Noto Sans CJK のフォントファイルが開かれ、再生・撮影・停止が完了した。本体との文字の画素比較や、SceneScript が後から別の文字集合を設定する場合のフォント切替は未検証。[文字の fixture](../../.cache/rewrite/p3-text-utf8/green.log) · [Text の ABI](../../.cache/rewrite/p3-text-utf8/text-abi.log) · [実素材](../../.cache/rewrite/p3-text-utf8/workshop.log) · [フォント読込](../../.cache/rewrite/p3-text-utf8/font-opens.log)

Image エフェクトの可視性設定にあるイベントトラックを、Image の SceneScript を実行する前に一度登録する。隔離 niri の通常 CLI で、プロパティ変更から開始したフレーム0のイベントが `thisObject.visible` を変更し、再度 `play()` しても重複配送されないことを画素で確認した。エフェクト側にスクリプトがない自動開始トラックは、所有 Image にイベントを渡す。Scene ABI にアルバムアートの URL を入力すると `mediaThumbnailChanged` でエフェクトが表示され、タイマーの期限と URL の削除のどちらでも元の画素に戻った。エフェクト可視性の補間キーとリンクの実素材例は未確認で、通常 CLI のメディア連携も未検証。[通常 CLI](../../.cache/rewrite/p3-effect-timeline/green.log) · [Scene ABI](../../.cache/rewrite/p3-effect-timeline/abi.log) · [描画と PCM](../../.cache/rewrite/p3-effect-timeline/timeline-audio.log)

通常の Image エフェクトの可視性キーを Rust で補間し、0.5 以上を可視として描画パスを選ぶ。隔離 niri の通常 CLI で、プロパティ変更からの開始、匿名の自動開始、SceneScript による同値書き込みの優先を画素で確認した。範囲外のイベントを含む設定でも有効なキーは再生される。イベントだけを持つ非表示エフェクトは、シェーダーが欠けていても所属 Image にイベントを届ける。親リンク付きの可視性キーと composite tint の補間は未接続。0.5 のしきい値の原版照合は未実施。[通常 CLI](../../.cache/rewrite/p3-effect-visibility-keys/green-final.log) · [Rust 評価](../../.cache/rewrite/p3-effect-visibility-keys/rust.log) · [Scene ABI](../../.cache/rewrite/p3-effect-visibility-keys/native-abi.log)

通常再生の Image は LWMP v7 の型付き設定から生成する。パペットレイヤー、描画設定、instance テクスチャを渡し、instance は Material の空きスロットを補う。隔離 niri で既知形式と MDLV0019 の変形後の画素、およびレイヤー停止時の instance テクスチャの画素を確認した。色文字列 `"255, 128, 0"` は Rust の区切り処理に従い橙色になる。旧 C++ の Image 色変換とは異なる。[Rust 試験](../../.cache/rewrite/p3-typed-image/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-image/native.log) · [パペット描画](../../.cache/rewrite/p3-typed-image/staged.log) · [通常 CLI](../../.cache/rewrite/p3-typed-image/cli.log)

通常再生の Sound は LWMP v8 の音源リスト、再生方式、初期無音フラグから生成する。音源リストの作者順と、初期無音の省略・null・真偽値を Rust fixture で確認した。隔離 niri の通常 CLI では、初期状態で無音の Sound が再生中のプロパティ変更後のタイムラインイベントで鳴り、同じセッションで画素も変化した。[Rust 試験](../../.cache/rewrite/p3-typed-sound/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-sound/native.log) · [通常 CLI](../../.cache/rewrite/p3-typed-sound/cli.log)

通常再生では、Rust が検証したルート Particle の変換・可視性・instance 上書きを LWMP v9 で渡す。隔離 niri で子 Particle の画素を確認し、通常 CLI で非表示の Particle をプロパティ変更で表示して、無音時とトーン入力時の画素を確認した。発生率の instance 上書きはエミッター生成時に読み取る。定義本体と子の設定は C++ が引き続き組み立てる。[Rust 試験](../../.cache/rewrite/p3-typed-particle/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-particle/native.log) · [親子描画](../../.cache/rewrite/p3-typed-particle/staged.log) · [通常 CLI](../../.cache/rewrite/p3-typed-particle/cli-override-final.log)

LWMP v10 はインライン定義と外部定義のエミッターを型付きで渡す。通常 CLI では両方の定義で無音と帯域6の入力を切り替え、Particle と SceneScript の画素を確認した。親子 Particle の描画と定義 oracle の再生成も通過した。エミッター ID が符号付き32ビットを超える入力は Rust が拒否する。旧 C++ は値を縮小していた。[Rust 試験](../../.cache/rewrite/p3-typed-emitters/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-emitters/native.log) · [通常 CLI](../../.cache/rewrite/p3-typed-emitters/cli.log) · [親子描画](../../.cache/rewrite/p3-typed-emitters/staged.log)

LWMP v11 はインラインと外部 Particle 定義のレンダラー設定と制御点を型付きで渡す。通常 CLI では制御点の X オフセット12を加えた位置で、無音時と帯域6の入力時の画素を両形式で確認した。親子描画と C++ 定義 oracle の再生成も通過した。型が不正なレンダラー設定や、完全な3成分を持たない制御点の文字列は Rust が拒否する。[Rust 試験](../../.cache/rewrite/p3-typed-particle-renderer/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-particle-renderer/native.log) · [通常 CLI](../../.cache/rewrite/p3-typed-particle-renderer/cli.log) · [親子描画](../../.cache/rewrite/p3-typed-particle-renderer/staged.log)

LWMP v12 はインラインと外部 Particle 定義の初期化子9種と演算子12種を型付きで渡す。通常 CLI では両形式で、初期化子が設定したサイズと `sizechange` による拡大を画素で確認した。ABI fixture で寿命と運動の値、および未知の初期化子タグの拒否を確認した。[Rust 試験](../../.cache/rewrite/p3-typed-behavior/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-behavior/native.log) · [通常 CLI](../../.cache/rewrite/p3-typed-behavior/cli-final.log)

LWMP v13 はインラインと外部の Particle 定義全体を型付きで渡す。通常再生の C++ は定義 JSON を再解析せず、子を作者順に構築する。親と子の元ファイルを準備後に削除しても描画計画を作成でき、隔離 niri で静的な子と eventspawn の期待画素を確認した。ABI は外部定義表を欠く v13 の Scene オブジェクト表を拒否する。[Rust 試験](../../.cache/rewrite/p3-typed-children/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-children/native.log) · [元ファイル削除](../../.cache/rewrite/p3-typed-children/source-removal.log) · [親子描画](../../.cache/rewrite/p3-typed-children/staged.log) · [通常 CLI](../../.cache/rewrite/p3-typed-children/cli.log)

LWMP v14 の Scene オブジェクト行は外部 Particle の参照名まで型付きで渡す。Rust は native 用にオブジェクト JSON を複製せず、通常再生の準備は型付き行からオブジェクトを生成する。Light・Shape・未知のオブジェクトはこれまでと同じく描画を持たない親として扱い、旧 C++ パーサーの種別警告は v14 では出さない。元ファイル削除後の準備、親付き Text の画素、および通常 CLI の Particle 音声連動・シェーダータイムラインを確認した。[Rust 試験](../../.cache/rewrite/p3-typed-objects/rust.log) · [ABI 試験](../../.cache/rewrite/p3-typed-objects/native.log) · [元ファイル削除](../../.cache/rewrite/p3-typed-objects/source-removal.log) · [描画試験](../../.cache/rewrite/p3-typed-objects/staged.log) · [通常 CLI](../../.cache/rewrite/p3-typed-objects/cli.log)

生成 Bloom は Image とパス定数を型付きで構築する。ABI fixture で浮動小数のサイズ・座標が文字列化で丸められないことと、5つの Bloom パスのシェーダー順を確認した。隔離 niri の通常 CLI で Bloom 有効・無効の画素を確認した。生成 Image が参照する Model／Effect／Material は既存のローダーを使う。[ABI 試験](../../.cache/rewrite/p3-typed-bloom/native.log) · [Bloom 有効](../../.cache/rewrite/p3-typed-bloom/cli-enabled.log) · [Bloom 無効](../../.cache/rewrite/p3-typed-bloom/cli-disabled.log)

LWMP v20 は生成 Bloom の Model・Effect と参照 Material を Rust の検証済みデータで渡す。隔離 niri の通常 CLI で有効・無効と起動時プロパティ上書きの画素を比較した。プロパティ連動で依存ファイルに不備があっても、Bloom を無効のまま使うシーンは準備できる。再生中の Bloom 切替は描画の再準備が必要として CLI が拒否する。[Rust 試験](../../.cache/rewrite/p3-bloom-assets/rust.log) · [ABI 試験](../../.cache/rewrite/p3-bloom-assets/native.log) · [有効](../../.cache/rewrite/p3-bloom-assets/cli-enabled.log) · [無効](../../.cache/rewrite/p3-bloom-assets/cli-disabled.log) · [起動時上書き](../../.cache/rewrite/p3-bloom-assets/cli-override.log)

Nix が Rust パッケージ向けに絞り込むソースに、Rust と C++ が共有する Bloom の JSON 3件を含めた。生成したソースで元ファイルと内容が一致することを確認し、そのソースから通常CLIを `cargo build --offline --locked` でビルドした。[ビルド記録](../../.cache/rewrite/p3-bloom-package/cargo-build.log)

画像の色合成とブレンド用 Material も Rust が準備し、既存の LWMP Material 表で渡す。起動時のプロパティ値に応じてパスを選ぶ ABI fixture では、元の2ファイルを取り除いた後も両パスを個別に準備できた。隔離 niri は起動時の権限エラーで停止し、通常 CLI の画素は未検証。[関連試験](../../.cache/rewrite/p3-generated-image-materials/rust.log)

通常再生では Scene 上の Particle も Rust の親子変換・継承可視性とローカルのタイムライン評価を使う。隔離 niri の通常 CLI で、非表示の親を再生中に表示すると、親の X 移動を反映した位置に Particle が現れることを確認した。無音と帯域6の入力をインライン・外部定義の両方で試した。生成された子 Particle は親のシミュレーション変換を使う。[Rust 試験](../../.cache/rewrite/p3-particle-hierarchy/rust.log) · [ABI 試験](../../.cache/rewrite/p3-particle-hierarchy/native.log) · [通常 CLI](../../.cache/rewrite/p3-particle-hierarchy/cli.log)

同じオブジェクト設定に SceneScript とタイムラインがある場合も、スクリプトが値を書き込むまではタイムラインを評価する。Rust fixture で同値を書き込んだ場合もスクリプトが優先されることを確認した。隔離 niri の通常 CLI では、停止中の Particle の位置トラックを再生中のプロパティ変更で開始し、移動前後と音声入力時の画素をインライン・外部定義の両方で確認した。[Rust 試験](../../.cache/rewrite/p3-particle-timeline/rust.log) · [通常 CLI](../../.cache/rewrite/p3-particle-timeline/green.log)

グループも共通設定の SceneScript とタイムラインを登録する。隔離 niri の通常 CLI で、非表示だった親を表示し、再生中のプロパティ変更で親の位置トラックを開始すると、子 Particle が親の補間に追従した。 Sound・Light・Shape を親にした場合も、共通の位置トラックの補間が子 Particle に反映された。[親レイヤーの回帰試験](../../.cache/rewrite/p3-nonvisual-timeline/cli.log)[通常 CLI](../../.cache/rewrite/p3-group-timeline/cli.log)

Workshop 3212731906 のオブジェクト297と557には、停止開始の alpha トラック `LogoShake` とフレーム0のイベント `文本框` がある。オブジェクト297のキーとイベントを通常 CLI の fixture に移し、元の `cursorClick` を再生中のプロパティ更新で置き換えた。イベント内の別レイヤーへの `visible` 代入は評価スナップショットに反映される。fixture でフレーム0の引数、別レイヤーの表示、alpha の補間と終了、再度の `play()` でのイベント重複がないことを確認した。[通常 CLI](../../.cache/rewrite/p3-workshop-alpha-cue/cli.log)

### タイムライン補間とイベント配送（2026-11-14）

Workshop 3233141951 の位置トラック2件を、全3成分のキーとハンドルを保ったまま矩形の fixture に移した。座標の基準を撮影範囲内に置き、ID 242 の従属 scale・alpha は外した。原版 build `26168761` を Wine／Xvfb、Linux の通常 CLI を隔離 niri で撮影し、同じフレームの線形マーカーの X で時計を合わせた。ID 45 のフレーム432–456付近では、両出力の X の差は平均0.47 px、最大1.31 px（15点、フレーム間は線形補間）。原版の誤差は Bézier の計算値に対して平均0.20 px、線形キー補間に対して3.26 pxだった。ID 242 の `wraploop` 境界付近では、原版と Linux の差は平均0.48 px、最大2.75 px（44点）。末尾の作者キー（847）から減速して先頭位置に着き、周期をまたいでその位置を保つことを両方で確認した。別の診断 fixture では原版は位置のキー配列が1・2成分のとき静止し、3成分そろうと進んだ。Linux の評価器は部分チャンネルも評価する。元作品全体の合成や画素一致は未検証。[入力の照合](../../.cache/rewrite/p3-authored-bezier/provenance.log) · [Bézier の比較](../../.cache/rewrite/p3-authored-bezier/compare-wide.log) · [ループ境界の比較](../../.cache/rewrite/p3-authored-bezier/compare-wrap.log) · [成分数の診断](../../.cache/rewrite/p3-authored-bezier/channel-count.log) · [Rust のタイムライン試験](../../.cache/rewrite/p3-authored-bezier/rust.log)

30 FPS・17フレームのループでは、イベント配送が使う f32 の境界を Rust の補間と共有する。直前の表現可能時刻では末尾側の値を保ち、境界で位置とシェーダー定数が先頭キーに戻る。Xwayland の描画 ABI fixture で同じ時刻に終端から先頭の順でイベントが配送され、同じ時刻を再描画しても重複しないことを確認した。[変更前の Rust 試験](../../.cache/rewrite/p3-timeline-clock-boundary/red.log) · [Rust 試験](../../.cache/rewrite/p3-timeline-clock-boundary/rust.log) · [描画 ABI](../../.cache/rewrite/p3-timeline-clock-boundary/native.log)

通常再生のイベント表は Rust が往路を整列し、往復再生の復路を行インデックスで渡す。fixture で未整列の入力と同フレーム2件を使い、記述順、折り返し端点の1回配送、ペイロードの共有を確認した。ABI は重複する復路インデックスと範囲外のインデックスを拒否する。SceneScript に配送する時刻とコールバックは引き続き native が扱う。[変更前](../../.cache/rewrite/p3-ordered-timeline-events/red.log) · [Rust 試験](../../.cache/rewrite/p3-ordered-timeline-events/rust.log) · [ABI 試験](../../.cache/rewrite/p3-ordered-timeline-events/native.log)

通常CLIはタイムラインイベントの配送対象を Rust の選択器で決める。単一・ループ・往復、同時刻、巻き戻し、長時間のスキップを確認した。f32 の時計の刻みがループ周期以上の場合は、イベント時刻を丸める前に比較し、先の周期を一度に配送しない。Xwayland の描画 ABI fixture に製品と同じ Rust 関数を接続し、プロパティ通知後のイベント順、同一フレームの画素、PCM 出力、巻き戻し後の重複防止を確認した。[Rust 試験](../../.cache/rewrite/p3-timeline-selector/unit.log) · [ABI 試験](../../.cache/rewrite/p3-timeline-selector/native.log) · [Rust 選択器付き描画試験](../../.cache/rewrite/p3-timeline-selector/production.log)

ABI fixture ではループ境界で終端を次周期の先頭より先に配送し、往復の折り返しでは端点を一度だけ配送した。非表示の専用 Text スクリプトにもイベントを届け、その書き込みを同じフレームの評価スナップショットで確認した。[ABI 試験](../../.cache/rewrite/p3-finish/final-abi.log) · [通常CLIの停止トラック試験](../../.cache/rewrite/p3-finish/paused-cli.log)

本体 build `26168761` の `0x1401a9d60–0x1401a9d87` では Bézier の X オフセットにキー間隔の半分を掛ける。Y はキー値へのオフセットを使い、`0x140172459–0x14017248c` は隣接する整数フレームの値を補間する。Rust をこれらに合わせ、`wraploop` も `0x1401a98b0` と同様に終端へ先頭値を置き、先頭の front の符号を反転して終端の back に使う。本体は `0x1401a8fed` で `step` をキーのビットにし、`0x1401a9d18` で次のキーの直前まで前の値を保持する。Rust の試験では、その保持と整数フレームの値同士を補間する境界を確認した。省略されたハンドルの `enabled` は本体と同様に有効とする。非単調な X や本体の f32 の停止誤差までの一致は未確認。[タイムライン試験](../../.cache/rewrite/p3-timeline-step/green.log) · [step の通常CLI試験](../../.cache/rewrite/p3-timeline-step/cli.log)

位置に加えて拡大率と回転を親子変換の前に評価する。LWET v3 で開始時停止トラックの経過秒と同値を含む SceneScript 書き込みを個別に渡す。隔離 niri の通常CLIで、親の拡大と90度回転によって子が移動することを画素で確認した。[Rust 試験](../../.cache/rewrite/p3-transform-tracks/rust.log) · [通常CLI](../../.cache/rewrite/p3-transform-tracks/cli.log)

LWET v4 で可視性トラックの経過秒と書き込みフラグも渡す。親の可視性が変わると子に継承し、SceneScript の書き込みを優先することを Rust fixture で確認した。通常CLIでは表示と非表示の画素を確認した。数値チャンネルの 0.5 を可視のしきい値とし、本体の変換規則との照合は残る。[Rust 試験](../../.cache/rewrite/p3-visibility-track/rust.log) · [通常CLI](../../.cache/rewrite/p3-visibility-track/cli.log)

相対ベクトルのタイムラインは、キーを準備する前に作者指定の基準値を各成分へ加える。本体の `0x1401a538a–0x1401a55c9` と `0x1401a8a86–0x1401a8a8e` でキー変換を確認した。Workshop 3400879974 の id 1127 から回転を取り出し、Bézier 補間、5秒周期の境界、子の追従とスクリプト書き込みの優先を fixture で確認した。同じトラックを描画 fixture に移して通常CLIで再生し、隔離 niri で子画像の位置変化を確認した。親子リンク付きタイムラインの評価は残る。[Rust 試験](../../.cache/rewrite/p3-real-puppet-events/relative-final.log) · [通常CLI](../../.cache/rewrite/p3-real-puppet-events/relative-cli.log)

本体の `0x1401a5269–0x1401a52f1` は `options.parent.key` を文字列として保持する。調べた実素材のリンク5組は、同じオブジェクトまたは同じシェーダー定数内で相互参照し、再生設定が一致していた。同一オブジェクト内で自動開始するこの形の組は、Rust が共通のシーン時刻で評価する。Workshop 3233141951 の位置と回転を使い、4倍の FPS にそろえた描画 fixture を通常CLIで再生した。位置と回転がともに反映された子画像の画素を確認した。シェーダー定数の評価は未接続。[Rust 試験](../../.cache/rewrite/p3-linked-timeline/final.log) · [通常CLI](../../.cache/rewrite/p3-linked-timeline/cli.log)

同一レイヤー内で相互参照し再生設定が一致するリンクは、最上位のトラックの経過時刻を共有する。位置 → 拡大率 → 回転の fixture では、通常 CLI で再生中のプロパティを変更すると、拡大率が画素に反映され、末端トラックのイベントが非ゼロ PCM を出した。ABI では開始前にイベントが発火せず、開始後に3トラックが同じ経過時刻を渡すことと、参照先が欠損または循環するリンクからイベントが発火しないことを確認した。本体の親子間の同時刻イベント順は未照合。[ABI 試験](../../.cache/rewrite/p3-timeline-chain/native-final.log) · [Rust 試験](../../.cache/rewrite/p3-timeline-chain/rust-final.log) · [通常 CLI](../../.cache/rewrite/p3-timeline-chain/cli.log)

Workshop 3554161528 の Camera（ID 3727）は 18 FPS・90 フレームの `zoom` を `origin` の親に指定する。ローカル Workshop 84件のうち、この組み合わせは1件だった。Rust は `zoom` を保持して LWMP v21 で渡し、相互リンクが成立する `origin` を評価する。Scene JSON を退避した準備試験と、再生中のプロパティ変更で停止中の `zoom` を開始すると子トラックのイベントが描画に反映される Xwayland の ABI fixture が通過した。カメラの投影とパス再生への適用は残る。[Rust 試験](../../.cache/rewrite/p3-camera-zoom-clock/rust.log) · [描画 ABI](../../.cache/rewrite/p3-camera-zoom-clock/native.log)

本体 build `26168761` の `0x140189205–0x14018924e` は末尾から可視の Camera を探し、祖先の可視性も確認する。正射影の `0x14017fd50–0x14017ff47` は共通の `zoom` と選択 Camera 側の `zoom` の積を XY 軸に掛ける。Rust は選択 Camera の倍率を評価し、LWET 入力 v7・出力 v3 で描画に渡す。通常CLIのプロパティ変更で停止中の倍率1→2のトラックを開始し、中心を保つ矩形が上下左右に広がる画素を確認した。描画 ABI では投影が特異になる倍率を既定値に戻すことも確認した。この時点では選択 Camera の倍率を適用した。[CameraTransforms の仕様](https://docs.wallpaperengine.io/en/scene/scenescript/reference/class/CameraTransforms.html) · [本体の命令](../../.cache/rewrite/p3-camera-projection/reference.log) · [描画 ABI](../../.cache/rewrite/p3-camera-projection/native.log) · [通常CLI](../../.cache/rewrite/p3-camera-projection/cli.log)

LWMP v22 はシーン共通の `general.zoom` をプロパティ参照ごと渡す。通常CLIで共通0.75と選択 Camera の2が合成1.5になり、Camera を非表示にすると共通倍率だけが残ることを確認した。共通1.25で再表示すると合成2.5になった。Camera のない未加工の Workshop 2832179930 でも、再生中の `zoom=1.4` の受付、撮影、停止を確認した。個別の倍率は fixture の画素で検証した。共通設定そのものに付く SceneScript の実行は残る。[描画 ABI](../../.cache/rewrite/p3-camera-general-zoom/native-final.log) · [通常CLI fixture](../../.cache/rewrite/p3-camera-general-zoom/cli-final.log) · [実素材の再生](../../.cache/rewrite/p3-camera-general-zoom/workshop-cli.log)

本体 build `26168761` は Camera の `path` を解決し、参照先の `paths` 配列から `options` と `center`・`eye`・`up`・`zoom`・`fov` を読む。Rust のアセット解決もこの形式を読み、同一ファイルを参照する複数の Camera で型付きデータを共有する。fixture では小数 FPS、ベクトルとスカラーのキー、不正なパスやキーの除外、壊れた参照先でも Camera が残ることを確認した。Workshop PKG の4件はすべて要素数0の `paths` 配列だった。[本体の読込](../../.cache/rewrite/p3-camera-path-input/reference-load.log) · [実素材](../../.cache/rewrite/p3-camera-path-input/workshop-inventory.log) · [Rust 試験](../../.cache/rewrite/p3-camera-path-input/related.log)

通常CLIでは選択 Camera のパスを正射影の位置・回転・倍率に反映する。本体の既定の選択分岐は候補から一巡につき一度ずつ抽選する。単一再生が終了した場合は次の更新で次候補を選ぶ。Rust は同一フレームの再評価で時計を進めず、可視のフレームだけでパスを進める。通常CLIの fixture は初期・中間・終端の画素と、非表示から再表示した最初の画素が停止位置に戻ることを確認した。本体の時計呼出し `0x1401f2e95–0x1401f2eda` はイベント通知先に null を渡す。順次再生の選択方法、SceneScript への姿勢反映、FOV と非空の実素材による比較は残る。[本体の選択処理](../../.cache/rewrite/p3-camera-path-playback/reference-selection.log) · [本体の時計](../../.cache/rewrite/p3-camera-path-playback/reference-clock.log) · [Rust 試験](../../.cache/rewrite/p3-camera-path-playback/related.log) · [通常CLI](../../.cache/rewrite/p3-camera-path-playback/cli-final.log)

本体 build `26168761` の `0x1401892d3–0x140189361` は選択 Camera の親子合成後の行列から位置と向きを取り、`0x14019db1c–0x14019db69` は位置をビュー座標から差し引く。LWET 出力 v4 は選択 Camera の評価済み `origin` を渡す。通常CLIでは停止中の原点トラックをプロパティ変更で開始し、カメラと逆向きのXY移動、2倍ズームとの合成、非表示後の中央への復帰を画素で確認した。v4 の正射影は移動をXYに限り、Zだけを変更しても表示を保つことをABIで確認した。[本体の命令](../../.cache/rewrite/p3-camera-pan/reference.log) · [実素材のRust評価](../../.cache/rewrite/p3-camera-pan/workshop-rust.log) · [描画ABI](../../.cache/rewrite/p3-camera-pan/native-final.log) · [通常CLI](../../.cache/rewrite/p3-camera-pan/cli-final.log)

本体の選択 Camera は合成行列の第2列を上方向、第3列を視線の逆方向に使う。LWET 出力 v5 では平面回転を渡し、通常CLIで横長の矩形が回転することを確認した。出力 v6 は親子の `Rz・Ry・Rx` 回転とスケールを適用した単位クォータニオンと XYZ 位置を渡す。パスの `eye`、`center`、`up` もビューに反映する。通常CLIで視線を60度傾けると平面画像の幅が半分になり、高さを保った。描画 ABI では選択解除時のビュー復元と遠クリップ面を確認した。透視 FOV は残る。[本体の Euler 行列](../../.cache/rewrite/p3-camera-3d/reference-euler.log) · [Rust 試験](../../.cache/rewrite/p3-camera-3d/rust.log) · [描画 ABI](../../.cache/rewrite/p3-camera-3d/native.log) · [通常CLI](../../.cache/rewrite/p3-camera-path-tilt-fixture/green.log)

Image の解決済み Z を画面投影に使う。通常CLIで同じ XY の2画像が、直接指定した Z と親から継承した Z の両方で、傾いたカメラの下では別位置に映り、カメラを隠すと重なることを確認した。描画 ABI ではパペットの最終パスに同じ Z が反映された。元の Workshop 3600630828 は再生・撮影・停止を確認した。3212731906 は変更前後とも準備に失敗し、本体の既定投影で正のワールド Z がどう扱われるかは未照合。[通常CLI](../../.cache/rewrite/p3-camera-image-depth-fixture/green.log) · [描画 ABI](../../.cache/rewrite/p3-camera-image-depth/native.log) · [実素材](../../.cache/rewrite/p3-camera-image-depth/workshop-3600630828.log)

SceneScript の `getCameraTransforms` と `setCameraTransforms` は静的カメラの `eye`、`center`、`up`、`zoom` を扱う。同梱 `scenescript64.dll` の setter は未指定の項目を null ポインターでホストへ渡す。通常CLIでは再生中のプロパティ通知から位置だけ、次に倍率だけを更新し、画素による反映と初期状態への復帰を確認した。getter のベクトルを変更してもカメラは変わらず、投影できない倍率を含む更新は全項目を拒否する。JS の `Vec3` コンストラクターとメソッドの既存の公開差、選択 Camera の切替と静的設定の組み合わせは残る。[公式 API](https://docs.wallpaperengine.io/en/scene/scenescript/reference/class/CameraTransforms.html) · [同梱 DLL](../../.cache/rewrite/p3-camera-transform-script/reference-api.log) · [通常CLI](../../.cache/rewrite/p3-camera-transform-script/cli-final.log)

本体の `0x140208252–0x1402083d3` では `fullscreen` の Image は通常画像の投影準備を飛ばす。Linux も全画面四角形の最終パスと全画面 passthrough の初回コピーに描画先全体を覆う投影を使う。通常CLIの2件で、Camera の移動と縮小後も全画面 Image の外周と色境界が固定され、通常 Image は追従することを確認した。全画面 Puppet と本体との画素比較は未検証。[本体の命令](../../.cache/rewrite/p3-camera-view-investigation/scene-projection-and-fullscreen.log) · [通常 CLI](../../.cache/rewrite/p3-fullscreen-camera-fixture/green.log)

本体 build `26168761` の `0x1401a8fb2–0x1401a8fc8` はキーの順序を検査する。`wraploop` の分岐 `0x1401a5762–0x1401a5787` を通る場合だけ、`0x1401a990f–0x1401a9959` が再生長を超える末尾キーを除く。単一再生では `0x1401aa177–0x1401aa188` が時刻を length / fps に固定し、評価側の `0x1401a9bc0` は保持されたキーから補間区間を選ぶ。Rust も `wraploop` が無効なら再生長を超えるキーを保持する。Workshop 3554161528 の PKG から ID 3727 を取り出し、`origin` のフレーム0・41・90と、118フレーム目のキーを保持した `zoom` の開始値3・終了値1を確認した。合成 fixture では、再生長より先のキーが終端の補間に使われ、5秒以降の値が止まることを確認した。[変更前](../../.cache/rewrite/p3-authored-camera-timeline/red.log) · [関連試験](../../.cache/rewrite/p3-authored-camera-timeline/rust.log) · [実素材試験](../../.cache/rewrite/p3-authored-camera-timeline/real.log)

3554161528 の Camera を取り出した試験では、Rust の評価結果が開始時3、終了時1になった。壁紙全体は、1111が描画順で411に依存し、411が1111を親に持つため、従来は構築順が循環していた。Rust は親子関係と描画依存をそれぞれ検証し、構築順を共有できない場合は LWMP で描画順も渡す。描画側は親を先に構築し、子のFBOを準備してから親の主テクスチャとエフェクト入力を解決する。通常CLIのfixtureで両入力の画素を確認し、親のサイズを省略した場合も子の48×24のFBOから寸法を取得できた。各順序内だけで循環するデータは引き続き拒否する。[変更前の試験](../../.cache/rewrite/p3-compose-order/red-rust.log) · [描画ABI](../../.cache/rewrite/p3-compose-order/native-final.log) · [通常CLI fixture](../../.cache/rewrite/p3-compose-dependency-fixture/green.log)

未加工の3554161528は `Simple_Audio_Bars.vert` の余分な `#endif` で止まる。検証用にシェーダーの一行だけを補正すると、元の依存を保持した通常CLIで描画と停止が通過し、1111が411の220×220のFBOを解決した。カメラ移動を接続した版でも、同じシェーダー補正で通常CLIから再生し、実素材の Opening animation を同じセッションで無効・有効に変更して撮影と停止を確認した。本体同梱の D3D コンパイラーも余分な `#endif` をエラーとして返し、本体アプリ側の扱いは未確認。実素材の合成画素とカメラの動きは本体との比較が残る。[実素材のプロパティ操作](../../.cache/rewrite/p3-camera-pan/workshop-toggle.log) · [D3D コンパイラー試験](../../.cache/rewrite/p3-camera-projection/d3d-preprocessor-probe.log) · [シェーダーの診断](../../.cache/rewrite/p3-camera-projection/workshop-fbo-after-fix-unmodified-daemon.log) · [補正後の通常CLI](../../.cache/rewrite/p3-compose-order/workshop-final.log) · [FBOの登録と参照](../../.cache/rewrite/p3-camera-projection/workshop-fbo-compose-order-final-daemon.log)

自動開始する Image の数値シェーダー定数を Rust で補間し、オブジェクト ID・パス ID・定数名で通常描画に渡す。共有エフェクトマテリアルを使う2画像の通常 CLI fixture では、片方の赤成分が36から229へ変化し、未指定の緑・青は25、静的に上書きした画像の3成分は64を保った。[Rust 試験](../../.cache/rewrite/p3-shader-timeline/draw-rust-final.log) · [ABI 試験](../../.cache/rewrite/p3-shader-timeline/native.log) · [通常 CLI](../../.cache/rewrite/p3-shader-timeline/cli-final.log)

定数間で相互参照し再生設定が一致するリンクを、エフェクト上書き適用後の定数からパスごとに解決する。通常 CLI の fixture は、SceneScript の初期化時に取得した `getAnimation()` を再生中のプロパティ変更で開始する。同じ上書きが適用される2パスの補間とイベント1回の配送を画素で確認した。無名の停止トラックと、リンクの親を静的値で上書きした別画像は静止した。[通常 CLI fixture](../../tests/rewrite/test_scene_shader_timeline.py) · [ABI 試験](../../.cache/rewrite/p3-uniform-script/final-native.log)

Workshop 3660962877 と 3723257973 のタイムライン14件に `smoothing: null` があった。Rust はこの値を省略と同様に扱う。3660962877 の Image から取り出した alpha キーで開始・中間・終了の補間値を、通常 CLI の fixture で再生中のプロパティ変更によるシェーダー定数の補間とイベント配送を確認した。[Rust 試験](../../.cache/rewrite/p3-timeline-null-smoothing/rust.log) · [通常 CLI](../../.cache/rewrite/p3-timeline-null-smoothing/cli.log)

Image と Text の `alpha` トラックを Rust で評価し、描画値を LWET v2 の出力へ載せる。開始時停止の経過秒と SceneScript の同値書き込みを入力で区別する。通常CLIでは `alpha=1.0` の橙色と、`alpha=0.5` の背景との混合を画素で確認した。[Rust 試験](../../.cache/rewrite/p3-alpha-track/final-rust.log) · [通常CLI](../../.cache/rewrite/p3-alpha-track/cli.log)

通常の Scene 準備は Rust が検証した Image Model を LWMP で渡す。C++ はスロットと参照名を照合して描画用の型を組み立てる。隔離 niri で複数 Image の共有 Model が一度だけ開かれ、親の可視性に応じた画素を確認した。作者指定の Material も Rust が解決し、パス設定を LWMP で渡す。隔離 niri で Material の open が2回から1回になり、プロパティ変更がシェーダー定数と描画へ反映された。生成 Material と旧 ABI のファイル読込、定数設定のプロパティ接続は C++ が担当する。[Rust 試験](../../.cache/rewrite/p3-particle-evaluation/model-rust.log) · [Model の描画試験](../../.cache/rewrite/p3-particle-evaluation/model-green.log) · [Material の描画試験](../../.cache/rewrite/p3-particle-evaluation/material-green.log)

作者指定の Effect も Rust が FBO、パス順、描画先、bind と Material 参照を解決し、LWMP で渡す。隔離 niri で共有 Effect の open が3回から1回に減り、画素とスキニング前の適用順を確認した。生成 Effect と直接 ABI は C++ が担当し、Material を持たない `Swap` の実行は未対応。[ABI 試験](../../.cache/rewrite/p3-particle-evaluation/effect-abi.log) · [描画試験](../../.cache/rewrite/p3-particle-evaluation/effect-green.log) · [適用順](../../.cache/rewrite/p3-particle-evaluation/effect-order.log)

通常の Scene 準備で Rust が検証済みの Project を LWMP で渡す。隔離 niri で `project.json` の open が2回から1回になり、別名のシーンファイル、プロパティの初期値と再生中の変更を画素で確認した。`project.json` を退避しても準備でき、型タグが不正なパケットは拒否した。数値の Workshop ID は Rust の整数値を保持し、旧 C++ の32ビット変換とは異なる。この変更の時点では C++ がシーンファイルを開いていた。[描画試験](../../.cache/rewrite/p3-particle-evaluation/project-image-tex-nested.log) · [プロパティ試験](../../.cache/rewrite/p3-particle-evaluation/project-property-nested.log) · [ABI 試験](../../.cache/rewrite/p3-particle-evaluation/project-abi.log)

Image のシェーダー準備は主 TEX のヘッダーだけを参照し、Scene 内で同じ TEX のフォーマットを再利用する。共有 TEX の open が3回から2回になり、MDLV0017／0019 とアニメーションを隠した対照の画素を確認した。この変更の時点ではピクセルの展開とアップロードを C++ が担当した。[変更前](../../.cache/rewrite/p3-particle-evaluation/image-tex-red-matched.log) · [描画試験](../../.cache/rewrite/p3-particle-evaluation/image-tex-green.log)

通常 CLI で Rust が検証済みのカメラと全体設定を渡す。`camera` と `general` を削ったシーンでも準備でき、隔離 niri でプロパティに接続した背景色の画素を確認した。この変更の時点では一部の空白入り文字列とタイムライン原文を C++ が変換し、オブジェクト用にシーンファイルを開いていた。[ABI 試験](../../.cache/rewrite/p3-particle-evaluation/settings-abi.log) · [描画試験](../../.cache/rewrite/p3-particle-evaluation/settings-matched.log)

単一画像の静的 Image 主 TEX は、Rust が mipmap を検証・LZ4 展開し、LWMP で GPU アップロード用のデータを渡す。ARGB8888・RG88・R8・DXT1／3／5 が対象。共有 TEX が一度だけ開かれ、非圧縮・LZ4 の両方で期待画素を確認した。展開後の TEX はシーンあたり96 MiB、TEX 付き LWMP は128 MiBまでとした。Yuuka を含む Workshop 3件を通常 CLI で再生した。この変更の時点では埋め込み画像・動画、アニメーション、Image の主 TEX 以外と GPU 転送を C++ が処理した。[Rust 試験](../../.cache/rewrite/p3-tex-runtime/rust-final.log) · [描画試験](../../.cache/rewrite/p3-tex-runtime/app-verified.log) · [実素材](../../.cache/rewrite/p3-tex-runtime/steam-verified.log)

通常再生では Rust が `scene.json` を一度だけ開く。C++ は LWMP で受け取った共通設定と、型固有の作者指定フィールドからオブジェクトを作る。準備済みの `project.json`、`scene.json`、MDL を削除してもシェーダー計画を生成できた。この変更の時点では外部 Particle 定義の読込と型固有フィールドの解釈を C++ が担当した。[準備試験](../../.cache/rewrite/p3-particle-evaluation/scene-once-final.log) · [ABI 試験](../../.cache/rewrite/p3-particle-evaluation/scene-once-abi.log)

Image の主 TEX で、Rust が検証した TEXS0001〜0003 のフレーム表と各画像の mipmap も渡す。隔離 niri で TEXS0003 の異なる2画像が切り替わり、ファイルの open は1回だった。この変更の時点では埋め込み画像・動画と主 TEX 以外のデコードを C++ が担当した。[描画試験](../../.cache/rewrite/p3-animated-tex/app-verified.log)

外部 Particle の親と子の定義を Rust が解決して LWMP で渡す。元ファイルを削除してもシェーダー計画を生成できた。隔離 niri で親と子を1回ずつ開き、通常 CLI で eventspawn の左右の画素を確認した。各挙動フィールドと作者順の子設定は C++ がメモリー上で解釈する。[準備試験](../../.cache/rewrite/p3-particle-evaluation/external-project.log) · [描画試験](../../.cache/rewrite/p3-particle-evaluation/external-nested.log) · [通常 CLI](../../.cache/rewrite/p3-particle-evaluation/external-cli-final.log)

Image の埋め込み画像を Rust の準備処理から同梱の stb_image で RGBA8 に展開する。公称 mipmap 寸法と実画素寸法を別々に渡す。隔離 niri で公称8×4、実画素2×2の PNG 2枚が入った TEXS0003 の表示と一度だけの読込を確認した。埋め込み画像はシーンあたり24 MiBまで展開し、上限を超える画像は C++ で読む。[描画試験](../../.cache/rewrite/p3-embedded-image/nested.log) · [Rust 試験と実素材](../../.cache/rewrite/p3-embedded-image/final.log)

動画 TEX の単一ストリームを Rust が読み、展開済みの動画バイト列を LWMP で既存の libmpv プレイヤーに渡す。B4 の動画 indicator と、Workshop で確認した動画ビット付き B3 形式の mipmap に対応する。転送枠に収まらない素材は既存のファイル読込経路を使う。隔離 niri の fixture で赤と緑のフレーム、1回の TEX 読込、セッションの解放を確認した。Workshop 3351072238 と 3723257973 から取り出した TEX は通常CLIで描画できた。転送上限を超える素材を含む Workshop 3600630828 は、既存の動画ファイル読込で未加工の壁紙を表示できた。3351072238、3660962877、3723257973 の壁紙全体は GLSL 変換で停止した。埋め込み libmpv の端末機能を無効にし、動画から静止 Scene への切り替え後もデーモンの SIGTERM ハンドラーが残り、終了コード0で止まることを確認した。[対象試験](../../.cache/rewrite/p3-video-tex/final.log) · [終了試験](../../.cache/rewrite/p3-video-tex/shutdown-green.log) · [元素材の診断](../../.cache/rewrite/p3-video-tex/steam-diagnostic.log)

Image のベース・追加パス、instance、Effect の Material と上書きが指定したファイル TEX を Rust の準備対象に含める。主 TEX を先に確保し、任意 TEX は残りの転送枠に収まる分だけ渡す。隔離 niri で追加スロットとアニメーション TEX が各1回だけ開かれ、任意ユーザーテクスチャが欠けても期待画素が表示された。この時点では、シェーダー宣言の既定テクスチャを C++ が解決した。[Rust 試験](../../.cache/rewrite/p3-image-pass-textures/rust-verified.log) · [描画試験](../../.cache/rewrite/p3-image-pass-textures/combined.log) · [実素材](../../.cache/rewrite/p3-image-pass-textures/steam-combined.log)

MDLV0019 の sora と後髪の実素材では、骨行列、頂点重み、キーの値から手計算した座標を Rust の出力と比較した。後髪はキー間と負速度も確認した。比較値は現行評価規則に基づく。この検証時点では #626 と #669 の報告対象素材は登録済み Steam ライブラリに未配置で、本体の実行出力との比較は未実施。[実素材試験](../../.cache/rewrite/p3-finish/mdl-real.log)

通常再生の準備ワーカーは、シェーダーのプリプロセス後に得た既定 TEX を Rust で読み、同じ描画計画に追加する。隔離 niri で include が指定した TEX の CPU 準備中の読込と画素を確認した。通常 CLI の音声連動 fixture でも、帯域6に反応する Image が既定 TEX の色で描画された。準備枠外の TEX は既存の native 読込を使う。[描画試験](../../.cache/rewrite/p3-shader-default-cli/result.log) · [通常 CLI](../../.cache/rewrite/p3-shader-default-cli/cli.log)

LWMP v15 は TEX の画像数を明示する。隔離 niri で、アニメーション指定のない2画像入り TEX の先頭画像が Particle に描画され、元 TEX の open が4回から1回に減った。既定 TEX の追加 ABI も v15 を受け付ける。[変更前](../../.cache/rewrite/p3-multi-image-tex/red.log) · [描画試験](../../.cache/rewrite/p3-multi-image-tex/result.log) · [ABI 試験](../../.cache/rewrite/p3-multi-image-tex/native.log)

LWMP v18 は画素を転送しない Image 主 TEX の形式をシェーダー準備へ渡す。ABI fixture では主 TEX を退避してもシェーダー計画を作成できた。隔離 niri の通常 CLI で、25 MiB に展開される PNG 入り TEX の画素を保ち、open を3回から2回に減らした。残る2回は Rust 準備と native アップロード。形式表は画素転送後の残り枠に収まる場合に渡す。[Rust 試験](../../.cache/rewrite/p3-image-header-format/rust.log) · [ABI 試験](../../.cache/rewrite/p3-image-header-format/native.log) · [変更前の CLI](../../.cache/rewrite/p3-image-header-format/cli-red.log) · [変更後の CLI](../../.cache/rewrite/p3-image-header-format/cli.log)

LWMP v19 は、Rust 側で展開済み RGBA が転送枠を超える場合に、埋め込み画像の符号化データと検査した寸法を渡す。native はアップロード時に実寸を再確認して復号する。隔離 niri の通常 CLI で、25 MiB に展開される PNG 入り TEX の画素が一致し、元の TEX の open が2回から1回に減った。符号化データが準備枠に収まらない場合や、TEX 1件の RGBA 展開が 64 MiB を超える場合はファイルから読む。ABI 試験では追加 TEX として受理し、空データと展開上限超過を拒否した。[変更前](../../.cache/rewrite/p3-encoded-image-tex/red.log) · [通常 CLI](../../.cache/rewrite/p3-encoded-image-tex/cli.log) · [ABI 試験](../../.cache/rewrite/p3-encoded-image-tex/native.log)

### Coffee Break の実素材検証（2026-11-15）

**判定：既存変更で解消確認済み（現在の通常 CLI）。** #626 本文の MDLV0019 未対応と髪・顔の分離について、実素材の読込・評価・描画と利用者の目視確認を根拠とする。MDLV0019 を受理する Rust パーサーと、骨・重み・アニメーションを適用する通常再生経路は今回の確認以前から作業ツリーにあり、今回追加したのは回帰テストと検証記録である。旧 C++ 同期パーサーは0019未対応のままで、旧経路までの解消を意味しない。原版との全画素一致は、この報告症状の解消判定とは分ける。

#626 の Coffee Break（Workshop 2844426226）を導入し、未加工の `scene.pkg` から MDLV0019 の1036頂点・5229インデックス・20骨・4クリップを読めた。骨1に重み1を持つ頂点718で、clip 526 のフレーム10と作者指定4加算レイヤーの時刻0を、素材バイトから独立に計算した座標と照合した。時刻1での移動も確認した。実素材テストは1件成功、関連する `input_mdl` は39件成功・4件 ignored。実素材はリポジトリに同梱せず、`LWE_STEAMAPPS` を指定して追加テストを実行する。[実素材テスト](../../crates/scene/tests/input_mdl.rs) · [独立計算](../../.cache/rewrite/p3-coffee-break/mdl-independent.log) · [対象試験](../../.cache/rewrite/p3-coffee-break/mdl-test.log) · [関連試験](../../.cache/rewrite/p3-coffee-break/mdl-regression.log)

現在のソースで Scene DSO と app を対象ビルドし、隔離 niri の通常 CLI `--bg 2844426226` から無音・入力無効・60 FPS・stretch で起動した。Status の保存・表示状態、3時点の撮影、制御ソケット経由の Stop 成功とデーモンの正常終了を確認した。目視では髪・顔が大きく分離する症状は見られなかった。[通常 CLI](../../.cache/rewrite/p3-coffee-break/cli-id.log) · [描画](../../.cache/rewrite/p3-coffee-break/frame-0.png) · [バイナリ・素材の SHA-256](../../.cache/rewrite/p3-coffee-break/artifacts.json)

原版2.8.42は専用 Wine prefix・Xvfb・隔離 PulseAudio で同一ハッシュの素材を描画した。640×360の15秒・25秒でポーズの変化を確認し、935×1009でも撮影した。同寸法でも原版の popout は左右を切る構図、Linux は stretch で全体を表示し、時計の相対サイズも異なる。表示方式と再生位相は未統一で、画素互換や全頂点の正しさは未判定。#626 の別素材3796026374と #669 の素材3113287126は未検証であり、Issue全体の完了とはしない。[原版15秒](../../.cache/rewrite/p3-coffee-reference/pulse-frame-15.png) · [原版25秒](../../.cache/rewrite/p3-coffee-reference/pulse-frame-25.png) · [同寸法の原版](../../.cache/rewrite/p3-coffee-reference/matched-frame-20.png)

### Particle、TEX、親付き Text と依存順（2026-11-14）

原版 build `26168761` の `0x140237022–0x140237080` は、Sequence の位相を `age / lifetime × sequencemultiplier` から求める。シェーダーは位相の小数部分をフレーム数へ写す。通常 CLI では Rust がこの位置を評価する。寿命が同じ2粒子で異なる sidecar の `duration` を指定しても進行画素は一致し、ABI で半寿命の進行値が 0.5 になった。固定入力で倍率 0 と負の倍率も確認した。未加工の Workshop 2901706564 と 3003054952 は通常 CLI で再生・撮影・停止できた。原版との画素比較は未実施。`once` と Random frame は下記の追加検証で原版の挙動を確認した。[公式のスプライトシート仕様](https://docs.wallpaperengine.io/en/scene/particles/tutorial/spritesheet.html) · [原版の実行式](../../.cache/rewrite/p3-particle-sequence/original.log) · [通常 CLI](../../.cache/rewrite/p3-particle-sequence/green-cli.log) · [ABI](../../.cache/rewrite/p3-particle-sequence/abi-final.log) · [実素材 2901706564](../../.cache/rewrite/p3-particle-sequence/workshop-2901706564.log) · [実素材 3003054952](../../.cache/rewrite/p3-particle-sequence/workshop-3003054952.log)

本体同梱の `.tex-json` 298件のうち、配列を持つ52件はいずれもシーケンスが1件だった。ローカル Workshop 84件では `.tex-json` がなく、Scene・Particle・Material の JSON 1,834件からシーケンス番号や名前の指定例は得られなかった。複数シーケンスの作者指定形式は未確認。[素材走査](../../.cache/rewrite/p3-particle-sequence/corpus.log)

原版 build `26168761` の `0x14023b361–0x14023b381` は出生時に乱数の上位24ビットから位相を作り、`0x14023b4e9–0x14023b50e` で Random frame に設定する。Linux も位相を小数のまま保持する。倍率0と0.5の各32粒子で、位相の分布と生存中の画素の保持を確認した。原版のモード判定は `randomframe` のみを区別するため、`once` も Sequence として周回する。ABI で半寿命・倍率2の位相が0に戻ることを確認した。通常 CLI では Random frame を使う未加工の Workshop 2172298197 が再生・撮影・停止まで通った。[ABI](../../.cache/rewrite/p3-particle-random-frame/abi-final.log) · [実素材](../../.cache/rewrite/p3-particle-random-frame/workshop-random.log)

同じ build の `resourcecompiler64.exe` で、1フレームと2フレームのシーケンスを記述した sidecar から TEX を生成した。出力の `TEXS0003` には合計3行が順番に並び、シーケンス境界を表す別テーブルはなかった。Linux はコンパイル済みフレーム表を優先する。Rust のメタデータ読込とアップロード準備、通常 CLI のシェーダーで3フレームを確認した。コンパイル済みフレームのない素材には既存の sidecar 読み込みを使う。[原版コンパイラー](../../.cache/rewrite/p3-particle-random-frame/texture-compiler/frames.log) · [Rust](../../.cache/rewrite/p3-particle-random-frame/tex-green.log) · [通常 CLI](../../.cache/rewrite/p3-particle-random-frame/cli-final.log)

通常再生では箱・球エミッターの発生数と端数、および vortex の音声応答を、Scene に登録した Rust の評価器で計算する。Rust の固定帯域試験でしきい値と空き数を確認した。通常 CLI の無音入力では、音声応答なしのエミッターが発生し、音声連動のエミッターが止まることを画素で確認した。この変更の時点では、粒子の寿命・運動、子の生成管理と入力音声の帯域分割を C++ が担当した。[Rust 試験](../../.cache/rewrite/p3-particle-evaluation/runtime-rust.log) · [ABI 試験](../../.cache/rewrite/p3-particle-evaluation/runtime-ctest.log) · [通常 CLI](../../.cache/rewrite/p3-particle-evaluation/runtime-cli.log)

加齢と寿命判定、movement の位置・速度・重力・減衰を Rust に移した。寿命に達したフレームでも作者指定順に運動を適用し、その最終位置で子イベントを処理する。通常 CLI で死亡イベントの子が移動後の位置に描画された。[Rust 試験](../../.cache/rewrite/p3-particle-texture/final.log) · [ABI 試験](../../.cache/rewrite/p3-particle-evaluation/advance-ctest.log) · [通常 CLI](../../.cache/rewrite/p3-particle-evaluation/advance-cli.log)

Particle 評価器の版4で `angularmovement` の回転・角速度更新を Rust に移した。寿命に達したフレームでも直前の角速度で回転し、次のフレーム用に力と減衰を適用する。ABI fixture で `movement` に続く回転の配送順と45度回転した四角形の画素を、隔離 niri の通常 CLI で回転に伴う画素の変化を確認した。[Rust 試験](../../.cache/rewrite/p3-angular-movement/rust.log) · [ABI 試験](../../.cache/rewrite/p3-angular-movement/native.log) · [通常 CLI](../../.cache/rewrite/p3-angular-movement/cli.log)

Particle 評価器の版5で `alphafade`、`alphachange`、`sizechange`、`colorchange` を Rust に移した。隔離 niri の通常 CLI でフェード中の色と、寿命曲線後の値を振動演算の基準にした透明度・大きさの画素を確認した。[Rust 試験](../../.cache/rewrite/p3-particle-curves/rust.log) · [ABI 試験](../../.cache/rewrite/p3-particle-curves/native.log) · [通常 CLI](../../.cache/rewrite/p3-particle-curves/cli.log)

Particle 評価器の版6で `oscillatealpha`、`oscillatesize`、`oscillateposition` を Rust に移した。周波数・位相の抽選は従来どおり C++ で行う。描画 ABI で寿命曲線の出力が振動演算に渡る順序と画素を、隔離 niri の通常 CLI で透明度・大きさと X 軸だけに移動する粒子の画素を確認した。[Rust 試験](../../.cache/rewrite/p3-particle-oscillation/rust.log) · [ABI 試験](../../.cache/rewrite/p3-particle-oscillation/native.log) · [大きさと透明度](../../.cache/rewrite/p3-particle-oscillation/curves-cli.log) · [位置](../../.cache/rewrite/p3-particle-oscillation/cli.log)

Particle 評価器の版7で `controlpointattract`、`vortex`、`turbulence` の速度更新を Rust に移した。固定入力で制御点のしきい値と、非ゼロの音声応答が渦の接線成分だけを変えることを検証した。curl noise は旧 C++ の6点と比較し、描画 ABI で作者順と解決済みの値を確認した。隔離 niri の通常 CLI で3演算それぞれの移動先の画素を確認した。[Rust 試験](../../.cache/rewrite/p3-particle-forces/rust.log) · [curl noise](../../.cache/rewrite/p3-particle-forces/noise.log) · [ABI 試験](../../.cache/rewrite/p3-particle-forces/native.log) · [引力](../../.cache/rewrite/p3-particle-forces/cli-attract.log) · [渦](../../.cache/rewrite/p3-particle-forces/cli-vortex.log) · [乱流](../../.cache/rewrite/p3-particle-forces/cli-turbulence.log)

Particle 評価器の版8で定義済み初期化子9種の計算を Rust に移した。C++ は既存の乱数列、初期化の作者順、制御点とシーケンス番号を管理する。描画 ABI で生成時の大きさが寿命曲線の基準になることと、2個目の初期化で失敗したフレームの新規粒子が次の描画に残らないことを確認した。隔離 niri の通常 CLI で制御点を起点にした放射状の移動、乱流の初期速度による移動、角運動と寿命曲線の回帰を確認した。[Rust 試験](../../.cache/rewrite/p3-particle-initializers/rust.log) · [乱流の C++ 比較](../../.cache/rewrite/p3-particle-initializers/noise.log) · [ABI 試験](../../.cache/rewrite/p3-particle-initializers/native.log) · [放射状の移動](../../.cache/rewrite/p3-particle-initializers/cli-sequence.log) · [乱流の初期速度](../../.cache/rewrite/p3-particle-initializers/cli-turbulent.log)

通常CLIは `supportsaudioprocessing` を指定した Scene に、既定出力のモニターで得た平均帯域を渡す。隔離 PulseAudio と niri で、無音時と `--no-audio-processing` 指定時は対照の粒子だけが描画され、帯域6のトーンでは音声連動の粒子も描画された。壁紙の音声出力は `--silent` で停止し、音声処理を無効にした Scene へ切り替えた後は入力ストリームが解放された。[通常 CLI fixture](../../tests/rewrite/test_scene_audio_capture.py)

Scene ABI v2 で左右の16・32・64帯域を渡す。SceneScript の `engine.registerAudioBuffers` は左右それぞれと帯域ごとの算術平均を `Float32Array` で返す。ABI fixture で、メディア通知、タイマー、`update` が同じフレームの値を読み、配列の一つを転送した後も残りの配列が更新されることを確認した。シェーダーの `g_AudioSpectrum*` は左右を入れ替えた2フレームの画素で確認した。[AudioBuffers の仕様](https://docs.wallpaperengine.io/en/scene/scenescript/reference/class/AudioBuffers.html) · [ABI 試験](../../.cache/rewrite/p3-stereo-scene-abi/native.log)

PulseAudio の左右は KissFFT で個別に解析する。本体 build `26168761` の `0x14022a8a0` ではモード1と2が別の帯域配列を参照し、3は帯域ごとの平均からピークを取る。Linux では1を左、2を右に割り当てる。`0x14022aad2–0x14022aae5` に合わせ、正規化したピークには smoothstep をかけてから指数を適用する。隔離 niri の通常 CLI で片側トーンに対応する Particle と SceneScript の配列だけが反応し、平均は片側トーンにも逆位相トーンにも反応した。本体での物理チャンネルの割当と FFT 帯域分割は未照合。[Rust 試験](../../.cache/rewrite/p3-stereo-scene-abi/rust-particle.log) · [変更前の通常 CLI](../../.cache/rewrite/p3-particle-stereo-channels-fixture/red.log) · [変更後の通常 CLI](../../.cache/rewrite/p3-particle-stereo-channels-fixture/green.log)

乱流の公式文書は音声応答が位相に作用すると説明する。本体 build `26168761` の `0x14024295a–0x140242aa9` では応答を速度範囲に掛ける。位相差と速度範囲には、粒子生成時に保存した同じ補間値を使う。位相差と時刻によるオフセットを3軸に加え、作者指定の scale を掛ける。この経路には位相最小値の加算とノイズの正規化がない。[公式の乱流仕様](https://docs.wallpaperengine.io/en/scene/particles/component/operator.html#turbulence) · [本体の命令](../../.cache/rewrite/p3-stereo-scene-abi/turbulence-reference.log)

Particle 評価器の版9で粒子ごとの補間値を Rust へ渡し、音声応答で乱流の速度項を変える。描画 ABI で同じ粒子が2フレームで同じ補間値を使うことを確認した。隔離 niri の通常CLIでは、左指定の乱流が左トーンで粒子を移動させ、無音と右トーンでは生成位置を保った。モード3の乱流が2件ある Workshop 2901582518 は、未加工の状態で隔離 PulseAudio のトーンを再生し、描画と停止後の入力解放を確認した。個別の乱流の画素は fixture で検証した。本体のノイズ関数と補正済み時間刻みは未照合。[Rust 試験](../../.cache/rewrite/p3-turbulence-audio/rust.log) · [描画 ABI](../../.cache/rewrite/p3-turbulence-audio/native.log) · [通常CLI fixture](../../.cache/rewrite/p3-particle-audio-turbulence-fixture/green.log) · [実素材の走査](../../.cache/rewrite/p3-stereo-scene-abi/turbulence-inventory.log) · [実素材の再生](../../.cache/rewrite/p3-turbulence-audio/workshop-audio.log)

Workshop 3660962877 と 3723257973 の入れ子の `scriptproperties` に、明示的な `value` の中へオブジェクトを置く設定があった。Rust は作者指定 JSON と外側のプロパティ参照を保持し、C++ と同じく初期値を Null とする。通常CLIが Scene 入力を通過してシェーダー変換まで進むことを確認した。[入力 fixture](../../crates/scene/tests/input_scene_settings.rs) · [通常CLI](../../.cache/rewrite/p3-scene-workshop/cli-diagnose.log)

固定音声の Particle fixture で、無音・低振幅・高振幅の発生数と vortex による画素位置の移動を検証した。静的な子は親の制御点を座標変換してコピーし、指定時は親の粒子位置を子の制御点へ割り当てる。動的な子は、発生と死亡の位置、同じ親への追従、親の死亡後の放出停止、確率と個数上限を ABI fixture で確認した。Rust は3種類の動的な子の定義とマテリアルも事前解決する。隔離 niri の通常CLIでは同じ定義から生成した2インスタンスが準備済みプログラムを共有し、左右に同時に描画された。動的な子の境界条件と音声帯域処理は本体との照合が残る。[Particle 試験](../../.cache/rewrite/p3-particle-evaluation/dynamic-final-abi.log) · [Rust の参照解決](../../.cache/rewrite/p3-particle-evaluation/dynamic-resolver-green.log) · [通常CLI](../../.cache/rewrite/p3-particle-evaluation/dynamic-cli.log)

動的な子の生成判定と親から受け取る最終座標を Rust の評価器へ移した。通常CLIで、発生時の位置、追従終了時の位置、死亡時の位置の画素を確認した。[ABI 試験](../../.cache/rewrite/p3-particle-evaluation/child-events-ctest.log) · [通常CLI](../../.cache/rewrite/p3-particle-evaluation/child-events-cli.log)

本体 build `26168761` の `0x1401d1354–0x1401d13ad` は `eventfollow`、`eventspawn`、`eventdeath` を区別する。Rust と C++ で子の `maxcount` 省略時の値を本体の `0x1401c16f5` と同じ10にした。親11個を同時に発生させ、子が10個に制限されることを ABI fixture で確認した。Workshop 3212731906 の `particles/11.json` には `maxcount=0` の `eventspawn` がある。明示値は `0x1401d13e0–0x1401d13f7` で子レコードの `+0x70` にそのまま格納される。[入力試験](../../.cache/rewrite/p3-particle-child-default/rust-green.log) · [描画試験](../../.cache/rewrite/p3-particle-child-default/abi-green.log) · [子 Particle の公式仕様](https://docs.wallpaperengine.io/en/scene/particles/component/children.html)

本体の `0x14023aed0–0x14023aef4` は `eventfollow` と `eventspawn` の稼働数を上限と比較する。稼働数と `maxcount` がともにゼロなら生成せず、Linux の画素 fixture でも両方を確認した。`eventdeath` は `0x140237160–0x14023717a` で全行の残数を合算し、`0x1402373c8` で合計ゼロなら生成を飛ばす。残数のある別の行と混在すると、`0x1402373f0–0x1402374bc` の分岐では上限ゼロの行も生成候補になる。この混在時の分岐は実行コードからの推定で、本体での動的実行は未確認。[Linux の画素試験](../../.cache/rewrite/p3-particle-child-zero/native.log)

本体は死亡候補群の前に残数を32bitで合算し、`0x1402376a7–0x1402376aa` で生成ごとに減らす。行の稼働数が上限に達した際は `0x1402376ad–0x1402376bf` で当該死亡候補の後続行を飛ばす。`0x140237408–0x14023743b` は各訪問行で抽選を消費し、抽選値が確率より大きい場合だけ生成を拒否する。Linux は子を生成するたびに増える稼働数から同じ残数を再計算する。上限0・1・1の3行と同時に死亡する親2個の fixture では、最初の親から先頭2行の子が出た。3行目と次の親からは生成されなかった。Rust の固定乱数試験、Xwayland の描画 ABI、隔離 niri の通常CLIで確認した。[変更前](../../.cache/rewrite/p3-particle-death-budget/red.log) · [Rust 試験](../../.cache/rewrite/p3-particle-death-budget/rust.log) · [描画 ABI](../../.cache/rewrite/p3-particle-death-budget/native.log) · [通常CLI](../../.cache/rewrite/p3-particle-death-budget/cli.log)

追従する親が死亡すると、本体 build `26168761` の `0x140237320–0x1402373b0` は親IDに一致する子の放出を止め、`0x14022f640–0x14022f6b1` を通じて静的子孫にも停止を伝える。静的子の列への登録は `0x14022f080–0x14022f09b`、活動判定は `0x14022c310–0x14022c3ad`。更新後に活動がなくなった動的子は `0x140236512–0x140236594` で稼働配列から外れる。Linux の3世代 fixture では、親が死亡した後も静的な孫の既存粒子が寿命まで残り、放出停止と消滅の後、別の親が同じ1枠を使えた。Xwayland の描画 ABI と隔離 niri の通常CLIで確認した。本体で配列から外れた子が再利用されるかは未確認。[描画 ABI](../../.cache/rewrite/p3-particle-follow-grandchild/native.log) · [通常CLI](../../.cache/rewrite/p3-particle-follow-grandchild/cli.log)

Rust は生成順と依存先スロットを解決し、LWMP v2 で native へ渡す。隔離 niri の staged 経路で依存先と重なる画像の前後関係を確認した。Particle の主テクスチャは、有効な sidecar の先頭シーケンスか、埋め込み TEX のアニメーション表から Rust がグリッドを準備する。隔離 niri で両形式の画素を確認し、公式アニメーション TEX 52件を sidecar なしで読めた。別画像を参照するアニメーションのフレーム表は引き続き native が処理する。作者が別のシーケンスを指定する項目は確認できなかった。[描画試験](../../.cache/rewrite/p3-embedded-tex/nested-final.log) · [公式素材](../../.cache/rewrite/p3-embedded-tex/official.log)

主 Particle が Rust のグリッドを受け取る場合、C++ は sidecar と埋め込みグリッドの再計算を省く。隔離 niri で sidecar の open が2回から1回になり、画素が一致した。子 Particle も Rust がグリッドを解決し、LWMP で定義内の作者順インデックスを渡す。隔離 niri で静的な子と eventspawn の子の期待画素を確認し、親子で共有する sidecar の open が1回だった。[変更前](../../.cache/rewrite/p3-particle-evaluation/texture-cache-red.log) · [描画試験](../../.cache/rewrite/p3-particle-evaluation/child-sheet-nested-final.log)

親と子の主 Particle TEX は、Rust が検証した mipmap を既存の GPU アップロードへ渡す。アップロード用の TEX にある寸法とフレーム表をグリッド解決にも使い、同じ TEX の open が2回から1回になった。隔離 niri で sidecar、埋め込み、静的な親子 Particle の期待画素を確認した。転送枠に収まらない TEX のグリッドは別途ヘッダーから求める。[変更前](../../.cache/rewrite/p3-particle-tex-read/red.log) · [描画試験](../../.cache/rewrite/p3-particle-tex-read/green.log)

親・子 Particle の先頭 Material パスでは、追加スロットの `textures` と `usertextures` も Rust が準備する。fixture で両方のマテリアルを確認し、隔離 niri では追加スロットの期待画素を確認した。[入力試験](../../.cache/rewrite/p3-particle-pass-textures/rust.log) · [描画試験](../../.cache/rewrite/p3-particle-pass-textures/nested.log)

LWMP v16 は親・子 Particle のグリッドと同じヘッダーから取得した TEX 形式も渡す。隔離 niri の複数 mipmap を含む動画 TEX では、描画計画での形式再読込がなくなり、期待画素を保ったまま open が4回から3回に減った。この時点では動画データの読込と再生を native が担当した。[変更前](../../.cache/rewrite/p3-particle-tex-format/red.log) · [描画試験](../../.cache/rewrite/p3-particle-tex-format/regression.log)

単一画像で複数 mipmap を持つ動画 TEX は、Rust が先頭の符号化ストリームだけを渡す。後続の mipmap は範囲を検査し、ペイロードを読み飛ばす。隔離 niri では Particle と Image の TEX が各1回だけ開かれ、Image で赤と緑の動画フレームを確認した。動画の復号と描画は既存の libmpv 経路を使う。[描画・終了試験](../../.cache/rewrite/p3-video-mipmap/result.log)

アニメーション表のない複数画像の動画 TEX でも、Rust は第1画像の先頭ストリームだけを渡す。単一画像で TEXS アニメーション表を持つ場合はフレーム表も渡す。隔離 niri で両形式の赤・緑フレームと TEX の open 1回を確認し、TEXS の幅がシェーダーの `g_Texture0Rotation` に反映されることも画素で確認した。複数画像と TEXS を併用する場合も、先頭ストリームに加えて後続画像の寸法を渡す。幅128の先頭画像で動画を再生し、TEXS が参照する幅64の別画像でフレーム幅32を正規化する fixture で、期待画素と TEX の open 1回を確認した。[描画・終了試験](../../.cache/rewrite/p3-video-images/result.log)

静的な主 TEX にグリッドがない場合も、Rust がその結果を LWMP で渡す。親と eventspawn の子が空の sidecar を共有する fixture では、期待画素を保ったまま sidecar の open が4回から1回になった。sidecar がない場合の静的描画と、壊れた sidecar があっても埋め込みグリッドを使う場合の画素も確認した。[変更前](../../.cache/rewrite/p3-static-particle-grid/empty-red.log) · [描画試験](../../.cache/rewrite/p3-static-particle-grid/verified-niri.log)

Particle は非空の TEXS フレーム表があれば、そのグリッドを採用し sidecar を開かない。埋め込み表を持つ親と eventspawn の子が上限超過の sidecar を共有する fixture で、sidecar の open が0回、TEX の open が1回で、期待画素を確認した。通常 CLI でも上限超過の sidecar がある状態で描画を確認した。埋め込み表がなく sidecar が必要な場合は、サイズ上限超過を引き続き拒否する。[入力試験](../../.cache/rewrite/p3-compiled-particle-sidecar/input.log) · [描画試験](../../.cache/rewrite/p3-compiled-particle-sidecar/nested.log) · [通常 CLI](../../.cache/rewrite/p3-compiled-particle-sidecar/cli.log)

親付き Text では、親の90度回転と非一様スケールを同時に適用し、手計算したアンカー、字形の線・空白・外周を native ABI の9点と隔離 niri の15点で確認した。本体との画素比較は未実施。[native 試験](../../.cache/rewrite/p3-parented-text/native.log) · [staged 描画試験](../../.cache/rewrite/p3-parented-text/staged-final.log)

原版 build `26168761` を Wine の隔離ウィンドウで実行し、同じ埋め込み F と `pointsize=16` で親スケール1と0.5を比較した。160×96 出力の字形幅・高さは原版で67 pxと34 px、Linux では逆数補正の削除後に16 pxと8 pxだった。原版の `0x1401ad1c9–0x1401ad1f2` は FreeType に300 DPIを渡し、既定の縦アンカーはフォント指標を用いる中央揃え。Linux はピクセル指定と上端アンカーを使うため、絶対寸法と配置の差が残る。半スケールの親付き Text を含む未加工の Workshop 3122339805 は通常 CLI で再生・撮影・停止できた。[画素計測](../../.cache/rewrite/p3-parented-text/original/geometry.log) · [原版の命令](../../.cache/rewrite/p3-parented-text/original/layout-instructions.log) · [通常 CLI](../../.cache/rewrite/p3-parented-text/fractional-green.log) · [Scene ABI](../../.cache/rewrite/p3-parented-text/fractional-abi.log) · [実素材](../../.cache/rewrite/p3-parented-text/workshop-3122339805.log)

二段エフェクトでは、中間 FBO に書く反転パスと後続の反転パスを通常CLIから個別に切り替えた。同じセッションで0回・1回・2回の反転が切り替わり、エフェクト適用後にパペットで変形した位置の画素が期待値に一致した。プロパティで変わるパスは事前準備し、可視パスの構成が変わった時点で描画先と入力を組み直す。生成される合成 tint を切り替える条件は再準備を要する。[パス計画試験](../../.cache/rewrite/p3-finish/patches-final-rust.log) · [通常CLIの画素](../../.cache/rewrite/p3-effect-visibility/cli.log)

### Wallpaper Engine 本体の MDL 読込分岐（2026-11-14）

対象はローカル Steam App `431960`、build `26168761`、`version.json` の版 `2.8.42`（x64 PE の FileVersion `2.8.0.42`）。`steamapps/common/wallpaper_engine/wallpaper64.exe` の SHA-256 は `40e2ce021e9352324fadb3b8f72b8ba2a7ee95b71cc571d5b9f84be75cd993b0`。以下の命令アドレスは PE の優先 ImageBase `0x140000000` を使った静的アドレス。

**直接確認**

- `0x1401d5ba6` と `0x1401fbedd` は、非NULLの取得バッファと長さを共通の処理 `0x140261880` に渡す。この処理は先頭のNUL終端文字列を読み、`0x1402618cc–0x1402618de` でその4バイト目の直後を10進変換して `edi` に保持する（変換の基数は `0x1402c8314`）。
- 下表の3素材はいずれも `0x140261911` の件数が1。各レコードの `0x1402619a6` では17と19がともに版17以上の経路に入り、32ビット浮動小数点を6個読み、続けて `0x140261a1e` から4バイト値を読む。版21以上と23以上の追加読込は `0x140261b61` と `0x140261bd7` で飛ばす。`0x140262382` の版13以上の後続処理には両方が進む。
- `0x140261a3a–0x140261b2b` は、4バイト値をビットマスクとして、`.rdata` のマスク表 `0x140484a20` と幅の表 `0x1404849b0` を使って幅を合計する。`0x140261b3d` と `0x140261b55` は4バイト長付きのデータを2回読む（読込関数 `0x14009c5c0`）。
- 同じ関数は `0x1402624af` と `0x140263970` でそれぞれ `MDLS` と `MDLA` の4バイトを比較し、後続の数字を別に変換する。骨格の版2は `0x1402625c6` の版2以上の分岐に進む。アニメーションの版5は `0x140264d03` の追加読込に入り、`0x140264e05` の版6以上の追加読込を飛ばす。

ローカル素材のバイト列を上記のヘッダー読込順で照合した。オフセットはモデル先頭からの10進バイト位置。長さ欄は長さフィールドを除く。

| 素材 | マスクの位置と値 | 1番目のデータ | 2番目のデータ | 後続マーカー |
| --- | --- | --- | --- | --- |
| 0017 付属 `assets/models/editor/camera/camera.mdl` | 97、`0x0000000f` | 105、33,216 B = 692 × 48 | 33,325、3,342 B = 1,671 × 2 | MDLS／MDLA なし |
| 0019 Workshop `3232289987` の後髪モデル | 71、`0x0180000f` | 79、480 B = 6 × 80 | 563、24 B = 12 × 2 | `MDLS0002` 587、`MDLA0005` 775 |
| 0019 Workshop `3250881746` の `sora_puppet.mdl` | 69、`0x0180000f` | 77、163,840 B = 2,048 × 80 | 163,921、22,470 B = 11,235 × 2 | `MDLS0002` 186,391、`MDLA0005` 188,197 |

素材の SHA-256 は camera が `fe23dea9add22aca27e63f9f51726b283bf287cf7fd79925638a5849aafa0e91`、後髪モデルが `05b20eb310b55c0e9287a9b51ac91547887ca219b8d3f7cff52ade4bd127bcdf`（`scene.pkg` の 44,719,853 から 5,227 B）、sora が `aab5367a23bc95150416b1a70defd67b2666b9b493e2a28e171e08a106678b05`（同 6,900,779 から 223,629 B）。命令は `objdump -d -M intel`、テーブルの実バイトは `objdump -s` で上記アドレスを指定して照合できる。

**推定** — 後段のマスクから計算した幅を頂点のストライドと解釈すると、3素材の48／80バイトの頂点列と整合する。後続列の値は16ビットの頂点インデックスとして範囲内に収まる。6個の float は camera では頂点先頭3成分の各軸最小・最大に一致するが、0019の2素材ではすべてゼロ。各属性の名前、先行するマスクの役割、6個の float の一般的な意味は未確定。

調査時点のRustパーサーはMDLVのマーカーから頂点幅を選び、0017／0019を拒否していた。今回の本体調査で得たマスクと版分岐を、追加形式のfixtureの根拠にした。

**未解明** — 呼出箇所から描画までの経路と、本体での上記素材の実行時ロードは未確認。この調査時点では0017のアニメーション付き素材と #626／#669 の報告対象素材はローカル未配置だった。Coffee Break は11月15日に導入し、[実素材検証](#coffee-break-の実素材検証2026-11-15)を行った。骨格末尾とクリップ境界は次節、ボーン変換・補間・レイヤー・エフェクト順の独立した参照値は残件。本体との画素互換は未検証。

#### MDLS0002 の末尾と MDLA0005 のクリップ境界

上記と同じ Steam build `26168761` の `wallpaper64.exe` と MDLV0019 の Workshop 2素材を使用。実行ファイルと両素材は上記 SHA-256 を照合した。表の素材オフセットは MDL 先頭からの10進バイト位置で、範囲は開始を含み終了を含まない。命令アドレスは同じ PE ImageBase に基づく。

**MDLS0002 の直接確認** — 骨数を `0x1402624f4` で読み、`0x140262545–0x140262588` は各骨について NUL 終端文字列、4バイト値2個、4バイト長付きのデータ、NUL 終端文字列の順に読む。両素材では各データ長が64、後続文字列が空で、骨レコードの終了位置は1骨の後髪が682、8骨の sora が187032。MDLS マーカー直後の4バイト値は775／188197で、次の MDLA 先頭と一致する。`0x140261770` はこの値を入力長で上限処理して基点に足し、別フィールドに保存する。その場で読込カーソルが進むのは4バイト。

| 末尾の読込と命令アドレス | 後髪 `3232289987` | sora `3250881746` |
| --- | --- | --- |
| u16 件数 `0x1402625d5` | 682 = 0 | 187032 = 0 |
| 1バイトフラグ `0x14026273b`。非ゼロなら骨数に応じて64バイトずつ読む `0x140262780–0x1402627d2` | 684 = 0 | 187034 = 1、[187035, 187547) に8 × 64 B |
| u32 件数 `0x14026285f`、u16 件数2個 `0x140262a19`、`0x140262bfe` | 685、689、691 はすべて0 | 187547、187551、187553 はすべて0 |
| 1バイトフラグ `0x140263430`。非ゼロなら骨ごとに12 + 64バイトを読む `0x140263595–0x1402635e6` | 693 = 1、[694, 770) に1 × 76 B | 187555 = 1、[187556, 188164) に8 × 76 B |
| 1バイトフラグ `0x14026360d`。非ゼロなら骨ごとに u32 を読む `0x140263783` | 770 = 1、[771, 775) は [0] | 188164 = 1、[188165, 188197) は [0, 1, 2, 3, 4, 5, 6, 7] |

版2は `0x1402637b2` で版3以上の追加読込を飛ばす。上の読込幅を足すと、骨レコード後の93／1,165バイトを消費し、それぞれ775／188197の `MDLA0005` に到達する。

**MDLA0005 の直接確認** — マーカー後の u32 は5226／223628、クリップ数は1／2（`0x1402639a8`、`0x1402639b2`）。各クリップは8バイト値、NUL 終端文字列2個、float 1個、u32 3個を読み、主トラックを4バイト値、4バイト長、データの順に読む（`0x1402639de–0x140263a4d`、`0x140263a90–0x140263b06`）。後髪は4,356バイトのトラック1件、sora は各クリップに2,196バイトのトラック8件。版2以上の追加トラック読込は、両素材で MDLS 由来の件数がゼロのため通らない（`0x140263cd5–0x140263cfc`、`0x140263e7b–0x140263e87`）。

| 主トラック後の読込と命令アドレス | 後髪 | sora 第1クリップ | sora 第2クリップ |
| --- | --- | --- | --- |
| 版3以上の u32 件数 `0x14026468d` | 5192 | 205887 | 223594 |
| 版3以上と版4以上の1バイトフラグ `0x140264838`、`0x140264a1e` | 5196、5197 | 205891、205892 | 223598、223599 |
| 版5以上の float 6個 `0x140264d03–0x140264df8` | [5198, 5222) | [205893, 205917) | [223600, 223624) |
| 末尾の u32 件数 `0x14026536d` | 5222 | 205917 | 223624 |
| 読込後の位置 | 5226、NUL | 205921、第2クリップ先頭 | 223628、NUL |

表の件数、フラグ、float は3クリップともすべてゼロ。版5は `0x140264e05` で版6以上の追加フラグを飛ばす。クリップヘッダーの `[rbp+0xc0]` に保存された u32 もゼロで、`0x140264fc9` の bit 0 による追加読込を通らない。末尾件数が正なら `0x140265390–0x140265486` が float と NUL 終端文字列を反復して読む。末尾を読んだ後に `0x140265556–0x14026556b` が次のクリップの有無を判定するため、最終クリップにも同じ読込がある。

MDLA0005 の末尾が非ゼロの場合、Rust は float と文字列範囲を保持する。本体の `0x1401fcd8c–0x1401fcda4` と `0x1401fcf32–0x1401fcf4f` はこの列を再生状態へコピーする。JSON タイムライン側は `0x1401a953b–0x1401a9544` でフレーム番号を FPS で割り、イベント項目全体を文字列化して同じ形の列へ置く。この対応から MDLA の float も秒単位と判断した。`0x1401a9f60` は順方向で旧時刻を含み新時刻を除き、逆方向では新時刻を除き旧時刻を含む。周回時は境界の反対側も走査する。`0x1402001de–0x14020023a` が文字列を `animationEvent` フックへ渡す。

通常再生では Rust が LWMP v2 にイベント表を載せ、native がプロパティ通知後の時刻でイベントを選び、JSON オブジェクトを該当 Image の SceneScript に渡す。fixture では `name`、`frame`、追加フィールドを受け取ったイベントで Image が表示されることを、通常CLIと隔離 niri で確認した。一度の周回を含む区間選択は Rust fixture で確認した。長い時間飛躍では配送を1周分に制限し、1フレームのイベントを4,096件、JSON を合計1 MiBまで扱う。この時点では、非空イベントを持つ実素材、JS 引数の形式、速度変更と複数周回時の本体挙動の照合を残した。[Rust 試験](../../.cache/rewrite/p3-puppet-cues/final-rust-and-cli.log) · [ABI 試験](../../.cache/rewrite/p3-puppet-cues/abi-final.log) · [通常再生](../../.cache/rewrite/p3-puppet-cues/normal-final.log)

**推定** — MDLS の64バイト列は行列、最後の u32 列は骨インデックスに見える。どの座標空間の行列か、インデックスの参照先は利用側の追跡が必要。MDLA で観測した34バイトは、この3クリップの件数とフラグがゼロのときの読込幅。現行 Rust の MDLA0006 用の固定35バイト処理を版5に転用する根拠にはならない。

通常描画のパペットイベントは、周回時にクリップの両端で区間を分ける。長いフレーム間隔を1周期分に制限し、順再生では終端から先頭、逆再生では先頭から終端の順に配送する。ちょうど境界に到達した場合は、次の区間で端点を配送する。範囲外マーカーと配送件数の上限を native fixture で確認した。この時点では Rust と native の両方で時刻順に整列し、逆再生時には逆順にした。端点を含む周回区間と1周期の上限もそろえた。未整列のマーカーと長い順・逆再生区間を fixture で確認した。通常CLIの隔離 niri ではイベントが Image を表示する画素回帰を確認した。[Rust 試験](../../.cache/rewrite/p3-puppet-cue-parity/rust.log) · [native 試験](../../.cache/rewrite/p3-puppet-cue-parity/native.log) · [通常 CLI](../../.cache/rewrite/p3-puppet-seams/cli.log)

本体 build `26168761` のパペット更新 `0x1401fed67–0x1401fed89` はイベントの選択を `0x1401a9f60` に渡す。順方向の `0x1401aa00f` と逆方向の `0x1401aa03e` はいずれもレコード幅 `0x28` ずつ先へ進む。Rust と native は区間内で MDL の記録順を使うよう修正した。native は時刻索引で候補を絞り、配送上限を記録順に適用する。時刻が前後するレコードと同時刻の複数レコードを fixture で確認した。本体の `scenescript64.dll` はイベント種別6の解析 `0x18164eb0c–0x18164eb5b` で JSON のルート値を受け取る。ルート解析 `0x1801d63a0` には数値・文字列・真偽値・null の分岐もある。通常 CLI と隔離 niri の fixture で4種類のプリミティブが記録順で `animationEvent` に届くことを画素で確認した。不正 JSON ではライブラリが null を引数に設定する命令を確認したが、例外が残った状態でコールバックが実行されるかは未確認。[Rust 試験](../../.cache/rewrite/p3-authored-puppet-events/rust.log) · [ABI 試験](../../.cache/rewrite/p3-authored-puppet-events/native.log) · [SceneBackend 試験](../../.cache/rewrite/p3-authored-puppet-events/app.log) · [通常 CLI](../../.cache/rewrite/p3-authored-puppet-events/cli.log)

同一 Image に通常タイムラインのフレーム0イベントと、負速度の MDLV0019 ループクリップのマーカー2件を設定した。隔離 niri の通常 CLI で、タイムラインのイベント、逆再生の先頭と周回後のマーカーの順に SceneScript が受け取り、期待する位置と色に描画されることを確認した。[SceneBackend 試験](../../.cache/rewrite/p3-mixed-cues/result.log) · [通常 CLI](../../.cache/rewrite/p3-mixed-cues/cli.log)

パペットのマーカー区間は、レイヤーごとに保持した前フレームのクリップ位置と、現在の速度から求めた位置を使う。隔離 niri の通常 CLI で、非ループのクリップを速度0で待機させ、再生中に `rate=1` へ変更すると、0.25秒のマーカーを受け取って Image が表示された。非表示からの復帰やクリップ切替は新しい区間の起点から追跡する。この時点では通常再生にシーン時刻と現在の速度の積を使った。本体の `0x1401fed81–0x1401fed89` は速度を掛けた時間差を渡し、`0x1401a9fd9` で前の位置に加算するため、この時点では速度変更後のクリップ位置が異なった。[通常 CLI](../../.cache/rewrite/p3-puppet-live-rate/cli.log) · [SceneBackend 試験](../../.cache/rewrite/p3-puppet-live-rate/result.log)

ローカルの Workshop PKG 84件から MDL 65件とクリップ78件をエラーなく読み込み、非空のマーカーは0件だった。インストール本体の loose MDL 28件にはアニメーションセクションがなかった。Steam の userdata と compatdata にも追加の MDL・PKG はなかった。[Workshop 走査結果](../../.cache/rewrite/p3-real-puppet-events/workshop-final.log)

Workshop 3232289987 の後髪モデルのクリップ775に、フレーム0の JSON オブジェクト・null・数値・文字列・真偽値と、0.25秒の JSON オブジェクトを追記した。メッシュ・骨格・姿勢キーのバイト列は保持した。原版 build `26168761`（Wine／Xvfb）と隔離 niri の通常 CLI（`--silent`）の両方で、フレーム0の5件が記録順に届くことと、第2引数にバインド先の `origin` が入ることを画素で確認した。速度 +2 では起動直後、−2 では最初の周回直前に0.25秒のマーカーが届いた。いずれも2周分発火し、アニメーションレイヤーを初期非表示にした対照では発火しなかった。作者自身がイベントを設定した MDL と、再生中に非表示を解除した場合の原版挙動は未確認。[比較の検証結果](../../.cache/rewrite/p3-original-puppet-events/verify.log) · [原版の描画記録](../../.cache/rewrite/p3-original-puppet-events/original-value-trace.log) · [通常 CLI の描画記録](../../.cache/rewrite/p3-original-puppet-events/linux-value-trace.log)

通常再生のパペットはレイヤーごとにクリップ時刻を持ち、プロパティ通知後にフレーム間の時間差と速度の積を加える。LWET v6 で同じ時刻を姿勢評価へ渡す。LWMP v17 はマーカーのないクリップにも長さと再生方式を渡す。ABI fixture で一時停止と反転、非ループ端点への正確な到達と一度だけの配送を確認した。隔離 niri の通常 CLI では、停止中の待機時間を含めずに0.25秒のマーカーへ進み、受信後に Image を描画した。非表示中は時計を止め、クリップ ID が変われば時刻0から進める。本体の非表示・差し替え時の状態遷移は未確認。[Rust 試験](../../.cache/rewrite/p3-puppet-clock/rust.log) · [ABI 試験](../../.cache/rewrite/p3-puppet-clock/native.log) · [SceneBackend 試験](../../.cache/rewrite/p3-puppet-clock/app.log) · [通常 CLI](../../.cache/rewrite/p3-puppet-clock/cli.log)

**未解明** — MDLS の非ゼロ件数で読むレコードの全形式、12バイト値と行列の用途、MDLA の追加データ、最終 NUL の後続処理は未検証。本体とパペットの姿勢・合成画素が一致するかも未検証。

#### MDLV0014 と MDLA0006 の実素材（2026-11-14）

Workshop 2832179930 の MDLV0014 3モデルは、先行マスク `0x01800009` と52バイト頂点、MDLS0002、MDLA0002 を使う。Rust でメッシュ・骨・クリップを読み、モデルの SHA-256 と件数を fixture に固定した。

Workshop 3320489297 の Yuuka は MDLS0004 の補助要素2件に対応する MDLA0006 の271キートラックを持つ。主トラックの後のオフセット441470と451234から、フラグ 1／0 とそれぞれ9,756バイトのデータを確認した。Rust は補助要素の行列、各キーの位置・角度・拡大率と元データの範囲を保持する。2番目のトラックは開始位置が (94.61987, −168.3125, 0) で、100フレーム目には (95.924194, −214.49524, 0) に移動する。1番目のトラックは全271フレームで一定だった。本体は `0x1401fef25–0x1401fef7b` で補助トラックを評価し、`0x140200520–0x140200638` で要素別の行列を生成する。`0x140271ad6–0x140271b21` で補助行列の位置を読み、`0x1402723f2–0x140272452` では条件付きで別の階層行列の第4列を更新する。本体の `0x1402626c6–0x1402626ef` は補助要素の先行 u32 を参照キー、後続 u32 をマップ選択に使う。Yuuka の参照値 15 は `ik:true` を持つ `hand-tws` 骨のインデックスと一致する。MDLA の先行 u32 は本体がビットを検査し、要素とトラックの対応付けは記述順で行う。最終的な描画への影響は未確認。MDLE0002 はこの素材では18骨分の64バイト行列列で、MDLA0006 の終了位置の直後にある。Workshop 3464255936 では、MDLS0004 の直後がファイル終端になる2モデルも読めることを確認した。補助トラックが姿勢へ及ぼす効果は未確定。[MDL 試験](../../.cache/rewrite/p3-mdla6/steam.log) · [Workshop 内の読込走査](../../.cache/rewrite/p3-mdla6/inventory-final.log)

描画パスを持たない passthrough 画像と空の Text が評価器登録を妨げず、子の変換に使えることを ABI fixture で確認した。隔離 niri の通常CLIでは 2832179930、3320489297、3464255936 の未加工の素材がいずれも描画された。[ABI 試験](../../.cache/rewrite/p3-mdla6/empty-text-green.log) · [通常CLI](../../.cache/rewrite/p3-mdla6/steam-text-final.log)

Yuuka の補助行列はクリップ107のフレーム0・1・100で作者データと一致した。Rust は MDLS0004 の IK グループと、`0x140262a19–0x140262af1` が読む長さ配列を保持する。Yuuka の骨列は13・14・15。骨14と15の長さの合計は、f32 でルールの距離閾値 2049.11328125 と一致した。2番目の値は距離の下限で、Yuuka では0だった。長さ配列を持たないモデルも読める。`0x140272334–0x140272452` の位置更新は、通常分岐を通ったルールの件数が正の場合に行う。Yuuka には該当ルールが1件ある。実行時に選ばれる距離分岐と最終姿勢の変化量は未確認。[MDL と補助行列の試験](../../.cache/rewrite/p3-ik-distance/directions-final.log)

長さ配列は loader の引数から model object の `+0xe0` に置かれ、`0x140203797–0x1402037a6` が同じ配列を solver に渡す。solver は `0x140271da3–0x140271ddc` で骨列のインデックスを使って長さを読む。Rust は長さ配列に続く方向の一覧も保持する。Yuuka で骨13から14、骨14から15の方向を照合し、一覧がセクション末尾を越える入力を拒否することを fixture で確認した。

再生セッションの CPU 予算に、保持する骨長・方向レコード・IK グループとルールの配列を計上する。合成入力の追加割り当てが計上されることを試験した。Yuuka の読込試験も再実行した。IK の姿勢評価は後述の3骨チェーンで接続した。[予算試験](../../.cache/rewrite/p3-ik-distance/payload-green.log) · [Yuuka の読込試験](../../.cache/rewrite/p3-ik-distance/yuuka-recheck.log)

本体の `0x140200520–0x140200638` は補助要素の quaternion を行列に変換し、第4列に平行移動を置く。Rust の補助行列もスケールを適用せず、非一様スケールを持つ合成入力で90度回転とキー間の平行移動を確認した。Yuuka の Scene ではレイヤー `Arm` が clip 107 を既定で有効にし、速度は0.7。作者キーから IK 適用前の階層を再構成すると、全271フレームで骨13から補助目標までの距離は1005.41〜1024.83で、到達閾値2049.11を下回った。本体は到達可能分岐でチェーンを逆方向・順方向に更新し、先端と目標の距離の二乗が0.1以下で収束、最大10回で打ち切る（`0x140272c94–0x140272de8`）。方向制約と更新後の回転・子孫への伝播は照合が残る。[合成試験](../../.cache/rewrite/p3-ik-distance/aux-matrix-green.log) · [実素材試験](../../.cache/rewrite/p3-ik-distance/aux-matrix-yuuka.log)

本体の `0x140271c88–0x140271d06` は補助目標から曲がり方向を指定する補助点へのベクトルを、始点から補助目標への軸に垂直な平面に投影し、`0x1402720e5–0x14027221d` は位置の逆方向更新で平面への投影と反射を行う。固定 root の3骨を使う参照計算で、合成入力の逆向きの曲がりが1回で反転した。実素材の全271キーでは骨長を保ち、先端の距離の二乗が0.1以下になるまで最大5回かかった。この計算は追加の方向制約が無効という仮定を置く。本体の `0x1402731aa–0x140273489` は別配列に保持した基底に補正回転を右から掛け、位置を保持する。基底は `0x1401fc292–0x1401fc462` で組み立てた bind 階層からコピーされる。末端骨と通常評価の最終頂点は次段落に記録する。[合成試験](../../.cache/rewrite/p3-ik-distance/chain-fixtures-final.log) · [実素材試験](../../.cache/rewrite/p3-ik-distance/chain-yuuka-final.log)

Rust の通常評価で、Yuuka と同じ単一・分岐なしの3骨チェーンを、レイヤー評価と逆 bind 行列の適用の間に解く。到達範囲内では固定した基部から反復し、範囲外では目標から骨長に沿って逆方向に配置し、前進処理で根を元の位置へ戻す。末端骨の補助基底、親基底のコピー、距離による補間は `0x1402734c2–0x1402737ad` の分岐に従う。Yuuka の骨15は `ikr:true`、`ikrd:25` で、`ikfe` がない。実素材のフレーム100では、末端だけに重みを持つ2頂点で位置と向きを確認した。未加工の Yuuka を含む Workshop 3素材を通常 CLI で表示した。複数ルールの合成は後述する。特殊な子骨への伝播と、複数アニメーションレイヤーでの本体との照合は残る。[通常 CLI](../../.cache/rewrite/p3-ik-distance/pose-cli-final.log) · [実素材試験](../../.cache/rewrite/p3-ik-distance/pose-green.log) · [チェーンの合成試験](../../.cache/rewrite/p3-ik-distance/solver-rust-final.log)

補助トラックの加算基準は MDLS の補助行列を使う。本体は `0x1401ff8c9–0x1401ff8e1` でこの基準を渡す。末端基底の直接適用では `0x140214eb0` の近似正規化を再現した。通常の子骨は `0x140200c36–0x140200dc5` と同じく補正後の親とローカル行列を掛ける。Yuuka の派生 fixture で加算基準と末端に追加した子骨の頂点位置を確認した。元の Yuuka にはチェーン外の子がない。特殊フラグを持つ子骨と、MDLA 補助トラックフラグから最終適用マスクへの変換は未確認。[実素材と派生 fixture](../../.cache/rewrite/p3-ik-distance/propagation-real.log) · [通常 CLI](../../.cache/rewrite/p3-ik-distance/propagation-cli.log)

3骨チェーンの中間関節は、`ikce` と `ikrminl`／`ikrmaxl` に従い、入射骨を基準に逆方向・順方向の両方で角度を制限する（`0x14026df30–0x14026e339`）。補助目標が距離下限より近い場合は基部から下限まで押し出し、収束は元の補助目標との距離で判定する（`0x140271b8a–0x140271bd7`、`0x140272c94–0x140272d1f`）。ポールを持たない場合は投影・反射を省く。Yuuka の派生 fixture で距離下限を2200にしたときの、到達範囲内に収まる末端の位置と、許容角0にした中間関節で骨列が直線になることを確認した。方向がゼロ長のときは、有限な姿勢を保つ処理を選んだ。[ソルバー試験](../../.cache/rewrite/p3-ik-distance/limits-solver.log) · [実素材と派生 fixture](../../.cache/rewrite/p3-ik-distance/limits-real.log)

影響する骨が重ならない IK グループは、基部の骨順に通常評価する。本体はグループの基部を評価した時点で solver を呼ぶ（`0x1402037a6`）。合成 fixture で独立した2チェーンの末端位置、フレーム作業枠の上限、片方がもう片方の子孫に入る場合の扱いを確認した。準備済みグループと子孫のインデックスもセッションの CPU 予算に計上する。同じ subgroup の複数ルールは本体で記述順に固定係数 `1/N` の slerp を繰り返す（`0x140273804–0x140273cae`）。親子階層でつながる別グループの評価は後述する。[合成 fixture](../../.cache/rewrite/p3-ik-distance/multigroup-related.log) · [実素材](../../.cache/rewrite/p3-ik-distance/multigroup-real.log)

同じ根から分岐する3骨チェーンの複数ルールは、逆順の後退処理と記述順の前進処理をグループ単位で繰り返す。各前進ルールでは親を持つ共通根を元の位置に戻す（`0x140272a26–0x140272a58`）。最後に記述順の slerp を根の bind world 基底へ適用する。合成 fixture は2末端の位置と、ルール順の反転で根の角度が ±22.5 度に変わることを確認する。単一ルールにも同じ前進処理を適用し、到達範囲外でも根を固定する。通常 CLI で未加工の Yuuka を含む3素材を描画した。複数サブグループの評価は後述する。[合成 fixture](../../.cache/rewrite/p3-ik-distance/shared-root-related.log) · [実素材](../../.cache/rewrite/p3-ik-distance/shared-root-real.log) · [通常 CLI](../../.cache/rewrite/p3-ik-distance/shared-root-cli.log)

中間骨を共有し末端が異なる3骨ルールは、同じ位置配列に後退・前進の結果を書き戻す。収束判定は各ルールの前進直後に行い（`0x140272c94–0x140272d1f`）、最終基底は共有する最終位置から記述順に作る（`0x140272ea0–0x140273489`）。合成 fixture で後続ルールが先行ルールによる中間位置を使うことと、共有中間骨の基底を最後のルールが決めることを頂点で確認した。同じ末端へのルールも記述順に処理し、根の回転合成ではルールごとの寄与を保持する。同じ3骨・補助目標を参照する2ルールで、末端の位置と基底、および単独なら90度の根の回転が67.5度になることを合成 fixture で確認した。[合成 fixture](../../.cache/rewrite/p3-ik-distance/shared-tip-related.log) · [実素材](../../.cache/rewrite/p3-ik-distance/shared-tip-real.log) · [通常 CLI](../../.cache/rewrite/p3-ik-distance/shared-tip-cli.log)

1つの IK グループ内の複数サブグループは、共有位置に後退結果を逆順で書き、サブグループごとに根の位置を平均する（`0x140272334–0x140272452`）。前進は記述順で、親を持つグループ根だけを元の位置に戻し、ほかの根は共有位置を使う（`0x140272a26–0x140272a70`）。合成 fixture で両方の根の扱い、平均位置、共有骨の更新順を頂点で確認した。対象は補助目標を使う3骨ルールで、特殊ルールは未接続。[合成 fixture](../../.cache/rewrite/p3-ik-distance/subgroups-related.log) · [実素材](../../.cache/rewrite/p3-ik-distance/subgroups-real.log) · [共有骨](../../.cache/rewrite/p3-ik-distance/subgroups-shared.log) · [通常 CLI の再試験](../../.cache/rewrite/p3-ik-distance/subgroups-cli-final.log)

チェーン自体は別で、親側のチェーンの子孫に別グループがある場合も、骨順に評価する。Rust は親側の補正後に子孫の world 行列を更新し、その位置で後続グループを解く。親側の末端に子側をつないだ fixture では、親側の末端位置を保ち、子側の末端が親の補正を受けた位置へ移ることを確認した。本体の骨ループは補正後の親行列から通常の子骨を更新する（`0x140200c36–0x140200dc5`）。本体では未評価の骨の world 位置が前フレームから残る場合があり（`0x1401fdfef–0x1401fe038`）、Rust の同一フレームから再構築する初期姿勢との比較は未実施。別グループがチェーン骨を直接共有する場合も未接続。[合成 fixture](../../.cache/rewrite/p3-ik-distance/nested-group-related.log) · [実素材](../../.cache/rewrite/p3-ik-distance/nested-group-real.log)

本体の MDL loader は根骨ごとに IK グループ番号を記述順で上書きし（`0x140262ccb–0x140262d0e`）、骨の評価時はその番号のグループを呼ぶ（`0x14020365b–0x1402037a6`）。Rust も根骨ごとに最後のグループを選ぶ。同じ根とチェーンを指定し、距離下限が異なる2グループを入れ替える fixture で末端頂点の変化を確認した。隔離 niri では Yuuka を含む未加工の Workshop 3素材を通常 CLI から描画した。選ばれなかったグループだけに属する IK 子骨の行列保持と、根の異なるグループが同じチェーン骨を使う場合は未対応。[関連試験](../../.cache/rewrite/p3-ik-root-selection/green.log) · [実素材の回帰試験](../../.cache/rewrite/p3-ik-root-selection/workshop.log) · [通常 CLI](../../.cache/rewrite/p3-ik-root-selection/cli.log)

#### sora の基準姿勢と MDLS0002 末尾配列の利用先

同じ build `26168761` と sora 素材を使用。以下のオフセットは MDL 先頭からの10進値で、骨番号は0始まり。

- 本体の `0x1401d6e20–0x1401d6f45` は親の合成済み行列とローカル行列を掛ける。sora のデータを当てはめると候補の別配列は空なので、`0x1401d6e40` で主骨行列（`186421 + 78 × 骨番号`）を選ぶ。`0x1401d6f83` で合成結果を逆行列関数 `0x14005f730` に渡す。別経路の `0x1401d43cd` では逆行列と現在の骨行列を合成する。現行 Rust も主骨行列から逆バインドを作り、現在のワールド行列と掛ける。[Rust の逆バインド生成](../../crates/scene/src/input/mdl.rs) · [Rust のスキニング](../../crates/scene/src/evaluation/puppet.rs)
- 末尾の64バイト列（`187035 + 64 × 骨番号`）は主骨行列と6骨でバイト一致する。骨4の X 移動は主骨 `186781` の −1749.0742 に対し末尾 `187339` で −259.6343、骨5は主骨 `186859` の −1106.3613 に対し末尾 `187403` で −114.8583。両クリップの先頭キーを8骨分照合し、末尾側の行列と平行移動・回転・スケールが一致した。本体はローダー引数の `+0x48`（実行時オブジェクトの `+0x50`）へ直接格納する（`0x1401fbec4–0x1401fbedd`、`0x140262454`、`0x140262749–0x1402627d2`）。`0x1401fe309` が行列を読み、分解した姿勢を `0x1401ff874` が加算の参照値として渡す。Rust は主骨行列を逆 bind に使い、加算レイヤーの差分には末尾行列を使う。合成 fixture では先頭キー、末尾行列、描画用の逆 bind を区別して頂点で確認した。初回の部分ブレンドと加算も、分解済みの参照姿勢から始まる（`0x1401fee94–0x1401fee9b`、`0x1401ff32d–0x1401ff38e`、`0x1401ff837–0x1401ff874`）。参照列が空なら本体は主骨行列を分解する（`0x1401fe2d3–0x1401fe315`）。Rust は構造化 MDLV0014／0017／0019 の加算でもこの分岐を使う。[関連試験](../../.cache/rewrite/p3-ik-distance/mdls-partial-green.log) · [実素材試験](../../.cache/rewrite/p3-ik-distance/mdls-partial-real.log) · [sora の通常 CLI](../../.cache/rewrite/p3-ik-distance/reference-sora/cli.log)
- 末尾の76バイト列（`187556 + 76 × 骨番号`）は `0x1401d70ed–0x1401d71fb` で先頭の float 成分と後続行列を読み、階層合成行列と組み合わせて座標を計算する。座標判定後の `0x1401d7437` は対象レコードに骨番号を書き込む。別経路の `0x1401d4920–0x1401d4986` と `0x1401d4ab8–0x1401d4aca` も先頭3 float と後続行列を演算に使う。骨に紐づく判定領域の候補で、各 float の用途と最終頂点への寄与は未確認。

上記は命令と素材バイト列の照合結果。sora の実行時の到達経路、最終頂点、本体との画素互換は未検証。

## 限定実証の結果（2026-11-13）

NVIDIA RTX 4070／595.71.05、OpenGL 3.3、Scene 描画だけ現行 C ABI を使用し、転送・Rust EGL・CEF・シェーダー変換は個別の試作で測定した。製品の3出力 present、Rust の非同期シェーダー準備、CEF／GPUI の統合負荷は含まない。

| 試験 | 条件・結果 | 判断 |
| --- | --- | --- |
| Rust Xwayland/EGL・共有 GL | x11rb0.13.2／khronos-egl6.0.0／glow0.16.0／x11-dl2.21.0をCargo.lock固定。X11 platform明示、非表示windowと共有pbuffer。workerでcompile/link→fence/flush/clientWait後に公開。20プロセス×20描画で400/400期待画素一致、GL error0 | 準備側で完了を待ってから公開する方式を採用。ドライバー競合の無停止保証ではない |
| 決定的なScene描画 | authored-size、puppet-effects、静的Steam ID 3452980452。1920×1080、1／3セッション、固定時刻1秒、30フレームwarmup＋180標本、各3回。描画後glFinish。追加の3セッション各3回で先頭画像hashを比較し、さらに各3回の先頭RGBA画像全体のバイト比較も一致 | 各実行の4時点（0・60・120・179）では先頭画像との画素差0。180標本は時間測定。3セッション p95 は最大1.614ms、p99最大2.683ms。短時間の基準値で、present・音声は対象外 |
| Scene の生成 | 上記の初回18実行。生成後glFinishまで約2.8〜210ms、プロセス peak RSS 最大308,656 KiB | 生成はシェーダーだけでなく読込等を含む。キャッシュはドライバー／OSに依存しcold性能としない |
| CPU画像転送 | Xwayland/EGL、独立3テクスチャに1080p RGBA8 upload＋別FBOの640×360 readback、組の末尾でglFinish。60 warmup＋1000標本×3回 | p95 6.562〜7.344ms、p99 8.036〜8.798ms。共有メモリ初期実装を維持。実プロセス間コピー・CEF・GUI・合成は未計測 |
| 直接 GLSL の反例 | GLSL330 の float 配列添字は NVIDIA でコンパイル失敗。現行フォークの往復で int キャストが付き、補正形は成功 | 直接投入への置換条件を満たさず、往復変換を維持する |
| CEF PCM とゲイン | 固定 CEF135、WebAudio440Hz、44.1kHz／2ch／1024frame、120packet取得。PCMをファイル経由で隔離PulseAudioへ再生しmonitor録音 | gain0 RMS0、gain0.5 RMS0.0247637、gain1 RMS0.0495209。PCM経由ゲインを選定。ライブ転送・フェード・描画成功を証明する試験ではない |

Python ctypesで同じテクスチャを使い各転送ごとにglFinishした予備試験は50標本でp95 14.091msだった。独立テクスチャ・組単位同期のC試験とは条件が異なるため混ぜず、同期頻度と資源競合で予算超過し得る根拠として残す。CEF音声の試作ではGPU初期化エラーも出ており、音声callbackの証拠をWeb描画の合格に転用しない。CEF通常出力のmonitor録音は取得窓が不安定で、漏れ・二重出力なしとは判定しない。Rust EGL は既定 EGL_PLATFORM=wayland のまま明示 X11 platform で成功した。裸の libEGL.so ロードは失敗したため Nix 管理のパス指定が必要。

未完了は、実際の非同期準備中のフレーム時間、CEFの正式AV同期・統合時の二重出力防止、共有メモリとGPUIを含む統合転送、各キャッシュ条件の製品切替時間、画面切断・再接続と耐久試験。これらは[受け入れ条件の固定閾値](ACCEPTANCE.md#固定した既定値と合否閾値2026-11-13)で実装時に検証する。

測定ソース・生ログ・Cargo.lock・バイナリ／素材のSHA-256・再実行手順は[ローカル実証記録](/home/t4ko/.codex/visualizations/2026/11/12/01a1cfd5-f5b2-7fe0-abb6-7c1aee26bc33/architecture-probes/README.md)に保存した。このパスは測定ホスト固有で、リポジトリには実壁紙素材を同梱しない。

## 旧 C++ CLI の比較記録

以下は旧 C++ CLI と固定ベースラインの比較時点の記録。

Xvfb／Mesa で統合版と固定ベースラインの画素を比較した結果を示す。以下の比較用2系統はCEF終了修正を含む。表の数値は期待色と一致したサンプル数。3系統とも正常終了した。

| ケース | 統合版 | `a0ddce5` | 5パッチ適用済み `b016d7d1` |
| --- | --- | --- | --- |
| `authored-size` | 9/9 | 9/9 | 9/9 |
| `puppet-effects` | 6/6 | 1/6 | 3/6 |
| `parented-text` | 10/10 | 4/10 | 7/10 |

現行版のWebは初期プロパティ通知後の緑を含めて期待画素に一致し、終了コード0だった。固定ベースラインの実測色は製品の期待値には採用しない。

Web の初期通知ではプロパティの型とコンボの選択ラベルを保持する。数値コンボの小数を整数へ切り捨てる旧処理は修正したため、宣言値 `2.5` に対応するCLI指定とSceneの条件キーは `2.5` を使う（旧処理の `2` には一致しない）。実行中の動的プロパティ更新や専用ディレクトリAPIは対象外。

通常CLIの1分間隔のプレイリストでも Scene→Web→Scene の画素遷移、次のWebのHTML欠落時の旧Scene維持、SIGTERM後の正常終了とCEF終了を確認した。これは静的fixtureでの結果で、音声付きSceneの停止やWayland・実GPUの保証は含まない。

測定と目視確認の結果は次のとおり。終了修正版の全12プロセスは終了コード0だった。初回の300枚の比較で見つかった文字反転を修正し、影響する静的Sceneだけを各系統25枚ずつ再撮影した。

| Workshop ID | 用途 | 確認結果 |
| --- | --- | --- |
| `3452980452` | 静的Sceneの外観 | 文字の上下反転を修正。現行とdotfiles基準は25枚すべてRGB一致。upstreamには文字位置と引用符の差が残る。 |
| `1415834125` | 動的Scene | 3系統とも24/24区間で変化。車・人物・夕景の構図が一致し、雪や雲などの変化を目視確認。位相・乱数による差を含む。 |
| `3165339302` | 動画 | 3系統とも24/24区間で変化。階段と人物の構図、まばたきや髪の変化を確認。再生位相は未制御。 |
| `3650880224` | WebGL | 現行はキャラクターを描画し24/24区間で変化。両基準版は素材が待つ初期プロパティ通知に未対応で25枚すべて黒。外観・動きの一致は比較不能。 |

Webは比較環境だけでANGLE GLを指定し、素材の2K・idle設定を要求する。旧基準版には初期プロパティ通知がないため、同じCLI指定でも適用できない。黒画面を一致扱いせず、この素材を含む比較コマンドは失敗を返す。有効な系列も自動で外観一致とはせず、`review_required` として画像と測定値を確認する。

廃止前の sanitizer ターゲットでは、テスト・SceneScript のホストオブジェクト・TextureCache・CParticle・CSound・AudioContext／AudioStream／AudioDriver／SDLAudioDriver を ASan／UBSan で計装し、プロセスの割り当てを LSan で検査した。検査範囲は計装したコードで、ソフトウェア描画の隔離環境を使用した。Wayland では GLFW 修正後も288 bytesの残留で LSan 不合格だった。leak-check 直前の生存 Fontconfig 設定による所有と、相対 offset を LSan が追えないことを確認した。外部資源の明示回収は未検証だった。修正前の480 bytesとの比較・依存の適用範囲・再現手順は[ローカル調査記録](../../.cache/rewrite/p1-wayland-lifetime/RESULTS.md)を参照する。
