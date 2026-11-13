# シーン C ABI v1

`include/wallpaperengine/scene.h` を C または Rust FFI から利用する。シンボルは `liblegacy-scene.so`（CMake target `legacy-scene`）が提供する。旧CLIの `linux-wallpaperengine-lib` もこれを共有リンクし、同じ `CScene` を呼ぶ。対象は Scene。Web と Video はこの ABI に含めない。

`WALLPAPER_SCENE_ONLY=ON` でCEF・旧アプリ・出力ドライバーから分離してビルドできる。Scene内のMP4／動画TEXは `GLPlayer`／`MemoryStreamProtocol` を使うためlibmpv依存を暫定保持している。Rust mediaからの動画texture供給への移管と、libmpvの完全分離は未実装である。

## 所有権と呼出順

1. ホストが OpenGL 3.3 以上のコンテキストを作り（Debug ビルドでは GL_KHR_debug も必要）、描画スレッドで current にする。
2. `lwe_scene_create` にプロジェクト／共通アセットのディレクトリ、出力サイズ、世代番号、音声設定、GL 関数解決 callback と userdata を渡す。callback は同スレッドで同期呼出される。userdata は stop 完了まで有効に保ち、callback からの再入・例外・panic は禁止する。ABI バージョンと各構造体の `struct_size` はヘッダーに一致させる。失敗時の出力ハンドルは NULL。
3. `lwe_scene_update_frame` に時刻・入力・メディア・FFT のスナップショットを渡し、`lwe_scene_render` で借用 FBO に描く。present はホストが行う。`resize` は描画先のサイズ。`set_property` は文字列でプロパティ値を更新する。
4. 最後の出力を外すときも、元のコンテキストを current にして `stop`、`destroy` の順に呼ぶ。その後でホストの FBO とコンテキストを破棄する。`destroy` は停止を内包し、ハンドルを NULL にする。

同期create／旧CLIは、音声出力を要求してもdeviceを開けない場合に音声を省略して生成する。staged attachは `audio_enabled=true` で音声初期化に失敗すると `LWE_FAILED` を返し、消費済みplanと取得資源を回収する。

`lwe_scene_set_audio_gain(scene, generation, gain, mute)` はowner thread・セッション世代・停止状態を検査し、有限なgain 0〜1とmute 0／1を受け取る。拒否時は値を保持する。device未確保なら `audio_enabled=false` や同期createの無音フォールバックも含め `LWE_FAILED` を返す。元のvolumeでmixしたPCMへgainを乗算し、muteを優先する。staged attachは音声device／stream起動前からgain 0、同期createは既定1。無音中もPCMを消費する。構造体layoutとABI versionは不変だが、追加setterを使うバイナリは旧DSOへリンクできない。個別stream／scriptvolumeは未完了。RustのScene gain接続は限定検証済みだが、正式300ms AV同期は未合格。

全セッションの操作を一つの描画スレッドで直列化する。同時に生存するセッションは同じ GL コンテキストを使う。GLEW の関数ポインターと機能判定はプロセスで共有されるため、セッションの生存中に別コンテキストで GLEW を再初期化しない。同じセッションを別スレッドから呼ぶとエラーになる。解放済みハンドルの使用は禁止。停止は繰り返せるが、停止後の更新・描画・プロパティ変更は拒否する。

`set_property` の名前はプロジェクトに定義されたキー。combo は選択肢のキーに完全一致させ、slider は末尾に余分な文字がない有限の数値で内部の `int` 変換範囲に収める。bool は `true`、`false`、`1`、`0`。色は RGB(A) または16進表記（`#RGB`／`#RGBA`／`#RRGGBB`／`#RRGGBBAA`）で、数値成分は単一の空白またはカンマで区切る。未知の名前や不正な値は `LWE_INVALID_ARGUMENT` を返し、設定済みの値を保持する。

入力文字列は UTF-8、NUL を含まないポインター＋バイト長で、1文字列の上限は1 MiB。呼出中にコピーし、呼出後に入力バッファを保持しない。内部オブジェクトや返却バッファは公開しない。エラーは呼出スレッドごとに保持し、`lwe_scene_error` で呼出側のバッファへコピーする。エラー文字列は最大1023バイトへ切り詰めるため、Rust 側では UTF-8 の保証がないバイト列として扱う。例外はステータスに変換する。Rust 側の panic は呼出側で処理し、FFI 境界を越えさせない。

## ホスト管理の音声bridge

`lwe_scene_attach_managed_audio_v1(plan, options, bridge, out)` はdevice操作をホストへ委譲する追加入口。既存scene／attach optionsのサイズ・版と旧入口は変更しない。bridgeは `LWE_SCENE_AUDIO_BRIDGE_VERSION`（1）、完全一致のstruct_size、非NULL contextと全関数ポインターを要求する。検証失敗時はplanを保持し、構築開始後は消費する。bridgeをコピーしてcontextをretainし、音声無効時も検証・保持は行うがdeviceは開かない。

specは固定幅u32の5フィールド。native endian・interleaved F32、48kHz、stereo、512framesを要求し、取得specの完全一致を検査する。ホストがsink変換とopaque deviceを所有し、callbackへ渡すframe数は512以下、bufferはframes×2要素を保証する。取得spec不一致やopen／start失敗は回収後に `LWE_FAILED`・NULL出力となる。

順序はopen paused→renderer／streams構築→startで、初期gainは0。ホストはstartまでcallbackを呼ばない。render ownerからのopen／start／closeはprocess main threadへ同期proxyし、ホストはopen前にclose処理枠を予約する。停止完了までmainのpumpを継続し、その前にrender／control workerをjoinしない。startは先行書込みをcallback threadへ公開し、失敗を返す場合もcallbackが開始済みになり得る。vtableは例外・panic・Scene再入を禁止し、render ownerでのretain／releaseは失敗しないこと。

openの成否にかかわらず非NULL deviceはclose義務を持つ。NULLでのopen失敗はcallbackも将来のopen完了もないことをホストが保証し、結果を確定できなければホスト側でabortする。stopはstream mutexを保持せず `close_and_quiesce` を待ち、全callback終了・再発なしの確認後に元GL ownerでrenderer／streamsを破棄し、contextをreleaseする。close失敗やopen成功＋NULL deviceはuserdata等を解放せずabortする。管理serviceの生存中は、音声有効の旧create／attach／CLIを併用しない。

gain／muteは一つのlock-free atomic値で渡し、callbackのstream mutex取得失敗は無音になる。ただし既存 `AudioStream::mix` の `SDL_MixAudioFormat` 呼出と消費済みvector／dequeの解放は残るため、callbackがSDL非依存・allocator操作なしとはいえない。Rust AudioRuntimeのSDL独占契約には、main初期化後の管理device callback内で使う固定版F32 mixerだけの例外を設けた。有効・初期化済み・整列済み・非重複のbuffer、排他的destination／不変source、f32サイズの倍数のbyte長、volume 0〜128が条件であり、他formatやSDL操作全般を許可しない。根拠はsdl2-compat 2.32.68／SDL3 3.4.10に限定し、依存更新とadapter接続時に再確認する。Rust FFIの型と `Plan::attach_owned_managed_audio` は限定検証済み。mediaのgeneric open-paused／start／closeとapp bridge／ReadyPlanをdaemon mainのAudioRuntimeへ接続した。製品の音声無効Sceneもmanaged入口を使いdeviceは開かず、client未注入の音声有効要求は拒否する。同期proxyの待機も残り、native限定試験の成功は非ブロッキング・AV同期・製品フェードの合格ではない（[検証記録](rewrite/VALIDATION.md)）。

## フレームと GL

`initial_time`／`time`／`delta_time` は有限・非負の秒、`daytime` は一日の割合（0〜1）。`unix_time_ms` は Unix epoch ミリ秒（JavaScript Date の範囲 ±8,640,000,000,000,000）。create の `initial_time`／`initial_daytime`／`unix_time_ms` はスクリプト初期化から適用する。0 はそれぞれ経過時間0・午前0時・Unix epochであり、実時計への代替は行わない。

`Date.now()`、引数なしの `new Date()`、`Date()` は最新の `unix_time_ms` を読む。明示引数や `Date.parse`／`Date.UTC` は通常の Date と同じ。ローカル日時表示はプロセスのタイムゾーン設定に従う。`engine.setTimeout`／`setInterval` の遅延引数はミリ秒。これらは `time` 由来のミリ秒で進み、描画評価時に登録順で実行する。タイマーの経過時刻は逆行時に巻き戻さず、間引いた interval は1回だけ実行する。コールバック内で追加したタイマーは次回の評価まで実行しない。返却された関数でキャンセルする。カレンダー時計の補正はタイマーを進めない。CLI は経過時間に単調時計、日付に壁時計を使う。

マウス座標は出力の左下を原点とするピクセル値。更新ごとにフレーム番号が進む。同じ更新に対する複数回の render はシーン評価を再実行しない。出力は指定サイズへの stretch。FBO 0 は現在のデフォルト描画先を表す。FBO のサイズ・形式・寿命はホストが保証する。

create／update／render／stop／未停止の destroy は元の GL コンテキストを必要とする。GLEW の初期化を create 内で行う。GL 状態（FBO、viewport、program、VAO、buffer、texture、blend、depth、scissor 等）は保存・復元しない。専用の描画コンテキストを使い、ホストはその GL 状態を変更しない（FBO の作成・接続と present に必要な binding 操作を除く）。他のレンダラーと共用する場合、ホストは呼出前に GL の既定状態へ戻す。特に rasterizer discard、scissor、framebuffer sRGB は無効、polygon mode は fill、color mask は全有効とする。呼出後の状態は未規定なので、ホストの描画前にも再設定が必要。

`artwork_url` はローカル画像の絶対パスに `file://` を付けた文字列を渡し（percent encoding は行わない）、空文字列で解除する。メディア変更の購読通知は update 内で同期実行する。ABI 自身は非同期通知やキューを作らず、ホストから届いた古い世代の更新を拒否する。非同期取得を行うホストは容量制限付きキューで結果を集約し、現在の世代のスナップショットだけを渡す。stop は描画・購読・音声の所有物を破棄し、それ以降このセッションの通知を実行しない。

## CPU shader plan（stage 1）

`lwe_scene_plan_create` は `LWE_SCENE_PLAN_VERSION` と構造体サイズ、世代、project／assets、property snapshotから不変のplanを生成する。GL current・RenderContext・音声・SceneScript起動は不要。入力文字列をコピーし、独立planの生成と不変readは並行可能だが、attach／destroyは全read・convert・program-set準備の終了後に排他的に実行する。生成失敗時の出力はNULL、destroyはNULL handleを受理してポインターをNULLにする。

既知 MDL の描画用メッシュを渡す場合は `lwe_scene_plan_create_with_meshes_v1` に LWMP v1 パケットを渡す。パケットは必須で、native が借りるのは呼出中だけ。パペットを参照する全 Image について、作者順に一対一で行を渡す。native は形式・世代・サイズ・UV・インデックスと、各行の作者 Image ID・論理 MDL 名を検査する。欠落、順序違い、余剰行は拒否し、検証したメッシュを plan の所有データに取り込む。ホストはメッシュと元データの SHA-256 を同じ検証済み MDL から生成する。native は元 MDL を開かず、登録時はメッシュに付随するダイジェストと頂点数を評価器のレイアウトと照合する。取り込んだメッシュの描画には対応する外部評価ポーズが必要。旧 `lwe_scene_plan_create` と同期 CLI は従来の読込経路を使う。

`lwe_scene_plan_count` で件数を取得し、`lwe_scene_plan_copy_variant` で世代・pass ID・variant ID・補正済みvertex／fragment・変換条件・接続宣言をUTF-8 JSONとして呼出側へコピーする。NULL／容量0で必要長（NUL込み）を問い合わせ、容量不足はバッファを変更せず `LWE_BUFFER_TOO_SMALL` を返す。エラーは `lwe_scene_error` で取得する。接続宣言はactive reflectionではなく、variant IDだけではcompiler／toolchain版を含むcache keyにならない。

入力は1文字列1MiB・property4096件・文字列総量8MiB、出力はvariant4096件・source各stage4MiB／総量64MiB・JSON総量256MiBを上限とする。展開行・token・宣言数の詳細上限はヘッダーを正本とする。入力総量は読込前に検査するが、source上限は読込後の検査であり、既存asset全量読込・TEX全mipmap decodeを含む処理全体の容量保証ではない。

stage1は解析・variant列挙までを担い、後続の変換・借用は次のAPIで行う。

## CPU変換と完成programの借用（stage 2）

`lwe_shader_compiler_identity` をcache照会前に取得し、CPU cache keyを `(variant_id, compiler_identity)` とする。identityにはcompiler forkと変換pipelineのsource識別を含む。GL不要の `lwe_scene_plan_convert` は一組のsourceを変換し、不透明なconversionを返す。`lwe_shader_conversion_copy` で変換済みvertex／fragment、source／connection digest、compiler reflection、出力条件を含むJSONをコピーし、`lwe_shader_conversion_destroy` で解放する。cache hitでは保存JSONを再利用できる。copy／identityはNULL／0でNUL込み必要長を返し、容量不足はバッファを変更しない。`lwe_string.size` に渡すJSON長はNULを除く。conversion JSONは32MiB以下。

ホストworkerが共有contextでvertex／fragmentをcompile・linkし、全active uniform／attributeのdriver上の名前（`[0]`を含む）・GL型・配列長・locationをJSONへ記録する。fence／flush／client-waitを準備側で完了してから公開し、C++のGLEWを並行再初期化しない。`lwe_completed_program.struct_size` は構造体サイズと完全一致し、配列strideは固定。変換JSONとGPU reflection JSONを各recordへ渡す。

GL不要の `lwe_scene_program_set_prepare` は全pass／variantの一意な充足、世代・share group、digest・接続型を検証し、そのplan個体に結び付く不変handleを返す。JSONは各32MiB・総量256MiB以下をparse前に検査し、入力バッファは戻り後に解放できる。digest等の検査は真正性を保証しないため、呼出側は自己検証済みの変換結果または信頼済みcache metadataを渡す。setはGL programを所有しない。attach中は保持し、戻り後に `lwe_scene_program_set_destroy` で解放する。destroyは使用と排他にする。

`lwe_scene_attach` は元の描画contextをcurrentにし、planとsetへ排他的にアクセスして呼ぶ。optionsは `LWE_SCENE_ATTACH_VERSION`、外側struct_sizeは現構造体以上、内側scene.struct_sizeは完全一致、世代はplanと一致させる。sceneのパスは使わずplanの解析済み資源を消費する。検証失敗ではplanを保持するが、検証後の構築開始時に消費してNULL化し、その後の構築失敗でも戻さない。失敗時のScene出力はNULL。shader／model／fontの再読込はしないが、texture decode／upload等の資源生成は残る。

attachはJSON parse・source hash・reflection JSON生成を行わず、実GL programのlink／completion・reflectionの双方向一致を検査し、暗黙fragment出力は位置0、明示locationは宣言値と照合する。GLuintだけではsourceやshare groupを証明できないため、ホストは再利用しない非ゼロgroup IDと対応sourceから作った不変programを保証する。completion query非対応環境の完成確認もホストの責任。C++はborrowed programを再link・削除せずcompile待機もしない。ホストはattach前からstop／destroyまたは失敗cleanupの完了まで使用参照を保持し、その後に解放する。共通programを複数Sceneで借用できるが、直列化したrenderer呼出外でuniformを変更しない。

通常uniformはdrawごとに設定し、変更したuniform／配列要素は初期値へ復元する。既知のshader selector propertyは値検証・変更前に `LWE_REPREPARATION_REQUIRED` を返すため、新snapshot／世代で準備して差し替える。SceneScript制御のselectorはattachで明示拒否し、通常の計画済みtext scriptingは維持する。

旧同期createは比較・旧CLI用に残る。RustのCPU準備・GPU cache・使用参照は単一出力のmanaged音声CLI Scene backendまで接続し、Scene準備・描画のCPU／GPU予算を共有する。全体予算の一体化・動的更新は未完了。通常CLIの通し検証は隔離nested niri・private音声sinkの単一出力で成功したが、必須環境全体の受け入れは未完了。製品準備へ同期create fallbackを追加しない。動画TEX／MP4のlegacy libmpv内部shader処理は借用経路のcompileゼロ検証に含まれない。

## Rust フレーム評価器の登録

初回描画前に、Scene の所有スレッドで `lwe_scene_set_evaluator_v1` を一度呼ぶ。登録には構造体サイズの完全一致、`LWE_SCENE_EVALUATOR_VERSION`（1）、Scene と同じ世代、LWET v1 のアセットレイアウトと評価 callback が必要。native はレイアウトをコピーし、作者順のオブジェクト ID・親・種類や Image のレイヤー構成を照合する。パペット付き Image は初期化時に保持した MDL の SHA-256 と頂点数を照合する。登録時の MDL 再読込はない。

callback は描画中に所有スレッドで同期実行する。入力は読み取り専用の LWET v1 kind 3、出力は同じ入力に対応する kind 2。成功時は `LWE_OK` を返し、`output_size` に `output_capacity` と同じ正確なバイト数を書く。入出力領域とサイズの書込先は native が所有し、呼出中だけ有効。callback と userdata は stop／destroy 完了まで有効に保つ。同一 Scene の API への再入、例外、FFI 境界を越える unwind は禁止する。Rust wrapper は panic を失敗に変換し、その callback の再実行を拒否する。

native はプロパティ反映と通常の SceneScript tick の後に作者順のローカル値を渡す。結果は Scene ID・世代・frame ID・revision・レイアウトダイジェストが一致した場合に採用する。各フレームの revision は0から始め、Text 専用 script の実行後に入力が変わった場合だけ進めて再評価する。以降の描画が新しい評価を使い、描画済みオブジェクトは描き直さない。

callback の失敗や不正パケットは描画エラーとなり、評価結果を破棄する。同じフレームの再描画は拒否するため script も再実行しない。通常の評価エラーは次の `lwe_scene_update_frame` 後に回復できる場合がある。登録済み Scene で旧フレーム評価へ切り替える経路はない。既存 native の初期資源生成と Particle 固有の評価は残る。

## 検証

`scene-script-clock` は QuickJS で Date とタイマーを検証する。`scene-abi-render` はホスト時計を読むテキスト、借用 FBO の画素・リサイズ、停止後の操作拒否、コンテキストの破棄・再生成を確認する。

`scene-abi-media` はアルバムアートの未提供・追加・解除・再追加と、同じ GL コンテキストでの複数セッションを検証する。

`scene-abi-lifecycle` は画像・テキスト・パペット／エフェクト・未発火タイマーを持つテキスト・シェーダー生成失敗・粒子・音声・音声取得後の生成失敗の8ケースをwarmup後に各16回実行する。buffer／VAO／texture／FBO／shader／program の生成と削除を追跡し、stop／destroy 後に GL 名が残らず、借用 FBO／texture が有効なことを確認する。粒子の既知画素、SDLの実callbackによる非ゼロPCM出力、音声生成失敗直後の正常生成、音声open失敗直後・巻戻し前のSDL deviceと既存FFmpeg入力の生存、生成失敗後のclose、SDL close後のcallback停止、シーンより長生きする MediaSource から破棄後に通知する検査も含む。音声はSDLのファイル出力を使う。実施結果と未検証範囲は[検証記録](rewrite/VALIDATION.md#p1--c-依存整理と-c-abi)を参照する。

Nix開発シェルで対象をビルドし、比較シェルのXvfb／llvmpipeで実行する。sanitizerが成功した構成に合わせ、X11バックエンドを明示する。

```sh
nix develop path:. -c cmake -S . -B build/dev -DBUILD_TESTING=ON -DWALLPAPER_SANITIZE_LIFECYCLE=ON
nix develop path:. -c cmake --build build/dev --target scene-abi-contract scene-abi-render scene-abi-media scene-script-clock-test scene-abi-lifecycle scene-abi-lifecycle-sanitized
nix develop path:.#comparison -c env LWE_TEST_GL_PLATFORM=x11 LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a ctest --test-dir build/dev -R '^(scene-abi-(contract|render|media|lifecycle(-sanitized)?)|scene-script-clock)$' --output-on-failure
```

描画テストには GLFW が使える表示環境が必要。GLFW 3.4 以上では `LWE_TEST_GL_PLATFORM=x11` または `wayland` でバックエンドを明示できる。省略時は GLFW の既定選択を使い、選択されたバックエンドと GPU を標準出力へ記録する。

sanitized ターゲットはテスト・SceneScript のホストオブジェクト・TextureCache・CParticle・CSound・AudioContext／AudioStream／AudioDriver／SDLAudioDriver を ASan／UBSan で計装し、プロセスの割り当てを LSan で検査する。レンダラー全体のアクセス検査やドライバー内部のメモリ測定ではない。ソフトウェア描画の隔離環境で実行する。WaylandではGLFW修正後も288 bytesの残留でLSan不合格。今回の実行ではleak-check直前の生存Fontconfig設定による所有と、相対offsetをLSanが追えないことを確認したが、外部資源の明示回収やLSan合格を意味しない。修正前の480 bytesとの比較・依存の適用範囲・再現手順は[ローカル調査記録](../.cache/rewrite/p1-wayland-lifetime/RESULTS.md)を参照する。
