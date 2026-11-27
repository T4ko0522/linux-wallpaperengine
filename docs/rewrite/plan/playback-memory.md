# Rust 版の再生時メモリと解放経路

Video は完成画像を直接合成し、定常再生で使う全寸法のテクスチャを1枚減らした。RustScene では、2パス画像で使われていない作業面が次の候補になる。以下の GPU 容量は、実装の寸法・形式・同時保持枚数から求めた論理値。ドライバーの常駐量は実機で測る。対象は `rust-app` と、その再生経路でロードするライブラリである。[経路の選定](README.md#p3p4-の経路選定)

## VRAM を直接減らせる描画先

RGBA8 のカラー面は `幅 × 高さ × 4` バイト。FBO に接続したテクスチャは1枚として数える。1080p は 1920×1080、4K は 3840×2160 とする。

| 対象 | 現在の割当と削減候補 | 画素・寿命を保つ条件 |
| --- | --- | --- |
| RustScene の多段 Image | 複数パスまたはスキニングのある Image に、レイヤー寸法の作業面を2枚確保する。名前付き描画先のない常時有効な2パスなら、1段目が作業面0、最終段がキャンバスを使う。作業面1を省くと **1080p で 7.91 MiB／該当レイヤー**。 | 有効なパスの組み合わせごとに描画先と入力を調べ、必要枚数を決める。Effect の表示切替、直前の結果を読むパス、Puppet の最終描画も照合する。[作業面の予約と経路選択](../../../crates/app/src/render/image_passes.rs#L71) · [GPU 上の確保](../../../crates/app/src/render/rust_scene.rs#L1212) |
| Video の完成画像 | 定常再生では mpv に渡す作業面と、合成に直接使う完成画像の2枚。4K の予約量は **94.92 → 63.28 MiB／セッション**。デコーダーの surface と EGL の提示バッファは別に管理する。 | mpv の描画が `Pending` の間は前の完成画像を保持する。提示待ち中に出力の画素寸法が変わった場合は、直前の完成画像をリサイズ用の一時面へコピーできる。[front/back の入替](../../../crates/app/src/render/video/targets.rs) · [リサイズの処理](../../../crates/app/src/render/video_session.rs) |
| RustScene の最終出力 | 作品の投影寸法でキャンバスを持ち、最後にそのテクスチャを出力寸法の別の面へ描く。両寸法が一致する構成で、キャンバスをそのまま合成に渡せれば **4K で 31.64 MiB／Scene**。 | 出力パスには独自の頂点・UV とサンプリングがある。上下方向、アルファ、端の画素まで一致する範囲を特定する。異寸法へのリサイズ、失敗時の完成画像保持、プレビュー・撮影・クロスフェードでも照合する。[出力シェーダー](../../../crates/app/src/render/rust_scene.rs#L48) · [最終描画](../../../crates/app/src/render/rust_scene.rs#L1562) · [出力面の寿命](../../../crates/app/src/render/scene.rs#L751) |
| Web の描画解像度 | Web はキャンバスと同じ画素寸法の RGBA8 テクスチャを1枚使う。画質を選べる設定なら、4K 出力で Web の縦横を半分にして合成すると、その1枚は **31.64 → 7.91 MiB**。 | 画質との交換になるため個別に選択する案。CEF の論理表示寸法と画素倍率を区別し、文字、CSS のレイアウト、Canvas、ポインターの位置、リサイズ完了判定を確かめる。[Web の寸法](../../../crates/app/src/render/scene_backend.rs#L2002) · [テクスチャ形式](../../../crates/app/src/render/compositor.rs#L215) · [寸法の照合](../../../crates/app/src/render/scene.rs#L1353) |

**切替中の静的 TEX の重複**　RustScene は1つの Scene 内では同名アセットをまとめるが、GPU テクスチャを作成・所有する単位は RustScene ごと。切替前後の Scene が同じ GL 共有グループで同一内容の 4K RGBA8 TEX を使う場合、クロスフェード中だけ共有してもピークを **31.64 MiB／共通画像** 減らせる候補になる。まず同時表示中に内容・寸法・サンプリング条件の一致する画像を数える。同じファイル名で内容が違う2作品を区別し、片方を停止しても残る Scene が描けること、最後の使用者が停止した時に予約が戻ることを試す。[Scene 内の名前の集約](../../../crates/app/src/render/rust_scene.rs#L800) · [テクスチャ生成](../../../crates/app/src/render/rust_scene.rs#L1195) · [対応する TEX の条件](../../../crates/app/src/render/image_passes.rs#L371)

### Rust からネイティブ描画を呼ぶ Scene

- **屈折する粒子**　`REFRACT` が有効な粒子インスタンスは、それぞれ Scene と同寸法のコピー先を作る。イベントで生成する子も個別に初期化される。スプライトは描画直前に背景をコピーし、親と子を順に描く。同寸法のコピー先を Scene 内で1枚に共有できれば、同時に N 個あるときの削減候補は `(N − 1) × 幅 × 高さ × 4` バイト。4K で4個なら **94.92 MiB**。各粒子が読む背景には、それ以前の粒子の描画結果も含むため、コピーの順序と回数は保つ。[子の生成・描画順](../../../src/WallpaperEngine/Render/Objects/CParticle.cpp#L264) · [コピー先の生成](../../../src/WallpaperEngine/Render/Objects/CParticle.cpp#L2223) · [背景を読む時点](../../../src/WallpaperEngine/Render/Objects/CParticle.cpp#L2603)
- **固定で作る描画先**　ネイティブ Scene は影用の全寸法1枚、Bloom 関連に縦横 1/4 を1枚と 1/8 を2枚確保する。4枚とも使わない 1080p 作品なら **8.65 MiB／Scene**。また、ネイティブ Image はレイヤー寸法の main/sub を作る。通常の単一パスが Scene へ直接描かれ、外部参照もない場合、2枚で **15.82 MiB／1080p レイヤー** が候補になる。名前や別名を参照する Material、Effect、デバッグ描画、実行中の可視性変更を調べてから割当を遅らせる。これらの面には終了時の削除処理がある。[Scene の生成順と別名](../../../src/WallpaperEngine/Render/Wallpapers/CScene.cpp#L195) · [Image の2面](../../../src/WallpaperEngine/Render/Objects/CImage.cpp#L136) · [パスの描画先](../../../src/WallpaperEngine/Render/Objects/CImage.cpp#L480) · [CFBO の解放](../../../src/WallpaperEngine/Render/CFBO.cpp#L89)

## メモリが戻らない場合の内訳

| 状況 | コードと確認結果 | 改善・検証 |
| --- | --- | --- |
| Rust の Scene コールバックで panic | テクスチャアニメーション等の FFI は panic を捕捉し、失敗を返す際に payload を `mem::forget` する。実装を直接呼ぶ単体試験で、4 KiB の `Vec` を所有する payload を16回渡すと、16回とも失敗を返し、payload の `Drop` は0回だった。同じ panic を捕捉して破棄した対照では16回。**異常経路で再現した CPU ヒープの解放漏れ**。通常の壁紙でこの panic が起きる証拠は得ていない。 | プロジェクト準備で使っている、payload の破棄も `catch_unwind` で囲む方法を適用できる。通常の payload を回収し、破棄中に再度 panic した場合だけ二次 payload を隔離する。FFI から unwind しないことを併せて試験する。[評価コールバック](../../../crates/legacy-scene/src/callbacks.rs#L41) · [Rust アプリの登録箇所](../../../crates/app/src/render/scene.rs#L495) · [既存の破棄処理](../../../crates/app/src/render/project.rs#L625) |
| Scene 変換キャッシュの上限を下げた後 | 未使用予算に入るのはキーと JSON の文字列容量。実装の `Cache` に64バイトの異なるキーと2バイトの JSON を4,096件挿入し、各 lease をすぐ返した。未使用の計上は **270,336 B**、空のキャッシュからのヒープ割当増分は **1,401,392 B**。上限を0に下げると項目・計上ともに0になり、**532,784 B** の割当がキャッシュ破棄まで残った。Linux x86-64、rustc 1.99.1、System allocator に要求中のバイト数を計数し、独立2回で同値。 | 内容を退避しても `HashMap` の管理領域が残る。実作品のキー数・サイズ分布で件数とヒープを測り、上限の大幅引下げ時や空になった時の縮小を比較する。毎回の削除で再確保を招かないかも測る。[挿入・予算・退避](../../../crates/scene/src/cache.rs#L74) · [キャッシュ上限の反映](../../../crates/scene/src/cache.rs#L161) |
| Video の停止が完了しない | GPU プログラムの準備・キャンセルが完了するまで `RetiringVideo` がセッションと front/back を保持する。その後は mpv の終了ワーカーを待つ。最終 teardown の `wait_cleanup` は未完了なら待機を続ける。ドライバーや mpv が実際に停止した例は未観測。 | 準備ワーカーと mpv 終了ワーカーを別々に一時停止する試験で、どの段階に何枚・何件残るかを測る。待機を解除して停止が完了した後、予約とネイティブハンドルが基準値に戻ることを確認する。[GPU 側の解放順](../../../crates/app/src/render/video.rs#L85) · [mpv の終了待ち](../../../crates/media/src/lib.rs#L290) · [最終待機](../../../crates/app/src/render/scene_backend.rs#L3151) |

通常再生を続けるだけで GPU オブジェクトが増え続ける経路は、調べた範囲では特定できなかった。切替直後や障害時の使用量は次の寿命を踏まえて読む。

- **テクスチャとプログラム**　RustScene・Web・Video はリサイズ時に旧画像を保持して新しい描画先を作り、交換後に旧画像を解放する。Video の旧 front が back に回った場合は、次の準備まで旧寸法が残りうる。未使用シェーダープログラムは既定で最大256本・推定256 MiB の範囲で再利用される。推定量はソースの長さから算出する。停止直後は画像の枚数、処理待ち、未使用プログラム数を個別に記録する。[Video の面交換](../../../crates/app/src/render/video/targets.rs#L237) · [Web の交換](../../../crates/app/src/render/scene.rs#L1250) · [プログラムの見積りと上限](../../../crates/platform/src/gpu_cache.rs#L248) · [未使用分の回収](../../../crates/platform/src/gpu_cache.rs#L1080)
- **Web の共有メモリ**　既定の3スロットは CPU 側の memfd で、予約は `3 × 64バイト境界に切り上げたスロット容量 ＋ 256 B`。4K なら約 **94.92 MiB** を予約する。単一出力では現在の物理解像度まで容量を広げる場合があり、表示を縮めてもセッション中は固定。スロットを1枚にすると部分更新でも全面を読むため、まず2枚で破棄フレーム数・親の読み取り量・PSS を比較する。プレビュー用の共有画像、GUI の画像、アプリの Web テクスチャはそれぞれ所有者が異なる。[容量の決定](../../../crates/app/src/render/scene_backend.rs#L1351) · [予約とスロット数](../../../crates/media/src/web/image.rs#L295) · [部分読み取りの条件](../../../crates/media/src/web/image.rs#L508) · [プレビューの共有画像](../../../crates/app/src/daemon/playback_preview.rs) · [GUI での画像交換](../../../crates/gui/src/main.rs#L237) · [Web の停止完了判定](../../../crates/app/src/render/scene_backend.rs#L1620)

- **EGL の切り離し失敗**　Wayland ホストの障害処理では、ドライバーがコンテキストの切り離しを拒否すると、そのグループ・描画面・接続参照をプロセス終了まで保持し、ホストを再利用不可にする。ドライバーが参照し続ける可能性のあるウィンドウを保護するための処理。停止後に残った場合は、診断ログの `EGL unbind failed` と通常停止を照合する。[例外時に保持する資源](../../../crates/platform/src/wayland/host.rs#L937)

## 実機での判定

1. 同一の GPU・ドライバー・素材で、開始前、ウォームアップ後、再生中、切替中の最大値、旧セッションの停止完了後を採る。同じデーモンと GPU 共有グループを維持し、既存の耐久条件である壁紙切替1,000回、音声再接続100回、画面接続変更100回、連続稼働10分を使う。予算不足のリサイズも加え、元の寸法で1フレームが完了した後を比較する。[容量・耐久性の受け入れ条件](../ACCEPTANCE.md#容量設定耐久性)
2. GPU はアプリの予約量に加え、用途別のテクスチャ・FBO・プログラムの生成数と解放数、その時点の生存数を採る。対応ドライバーでは `/proc/<pid>/fdinfo` の `drm-resident-<region>` と `drm-total-<region>` を記録し、同一デバイスの同じ `drm-client-id` を重複加算しない。共有バッファは別クライアントにも現れうる。取得できない領域は欠測として扱う。CPU はアプリ・CEF 子孫・GUI の `smaps_rollup` の PSS、memfd 数、キャッシュの項目数を採る。[Linux DRM のクライアント統計](https://docs.kernel.org/gpu/drm-usage-stats.html#memory) · [Linux のプロセスメモリ統計](https://docs.kernel.org/filesystems/proc.html)
3. 同じ操作を繰り返し、停止完了後も生存数が増える資源は、生成元と最後の所有者まで追う。生存数が一定で resident だけが動く場合は、デコーダー・ドライバー・コンポジター側の保持も分けて測る。削減案は同じ素材の画素と実提示 FPS を照合し、Web の低解像度設定は画質との交換量を個別に記録する。
