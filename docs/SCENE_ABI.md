# シーン C ABI v3

`include/wallpaperengine/scene.h` を C または Rust FFI から利用する。シンボルは `liblegacy-scene.so`（CMake target `legacy-scene`）が提供する。旧CLIの `linux-wallpaperengine-lib` もこれを共有リンクし、同じ `CScene` を呼ぶ。対象は Scene。Web と Video はこの ABI に含めない。

`WALLPAPER_SCENE_ONLY=ON` でCEF・旧アプリ・出力ドライバーから分離してビルドできる。Scene内のMP4／動画TEXは `GLPlayer`／`MemoryStreamProtocol` を使うためlibmpv に依存する。現行の復号を継続する場合と Rust media からフレームを供給する場合の比較条件は [Scene 内動画の計画](rewrite/plan/video/TODO.md)にまとめる。

## 所有権と呼出順

1. ホストが OpenGL 3.3 以上のコンテキストを作り（Debug ビルドでは GL_KHR_debug も必要）、描画スレッドで current にする。
2. `lwe_scene_create` にプロジェクト／共通アセットのディレクトリ、出力サイズ、世代番号、音声設定、GL 関数解決 callback と userdata を渡す。callback は同スレッドで同期呼出される。userdata は stop 完了まで有効に保ち、callback からの再入・例外・panic は禁止する。ABI バージョンと各構造体の `struct_size` はヘッダーに一致させる。失敗時の出力ハンドルは NULL。
3. `lwe_scene_update_frame` に時刻・入力・メディア・FFT のスナップショットを渡し、`lwe_scene_render` で借用 FBO に描く。present はホストが行う。`resize` は描画先のサイズ。`set_property` と `set_properties` は文字列でプロパティ値を更新する。
4. 最後の出力を外すときも、元のコンテキストを current にして `stop`、`destroy` の順に呼ぶ。その後でホストの FBO とコンテキストを破棄する。`destroy` は停止を内包し、ハンドルを NULL にする。

同期create／旧CLIは、音声出力を要求してもdeviceを開けない場合に音声を省略して生成する。staged attachは `audio_enabled=true` で音声初期化に失敗すると `LWE_FAILED` を返し、消費済みplanと取得資源を回収する。

`lwe_scene_set_audio_gain(scene, generation, gain, mute)` はowner thread・セッション世代・停止状態を検査し、有限なgain 0〜1とmute 0／1を受け取る。拒否時は値を保持する。device未確保なら `audio_enabled=false` や同期createの無音フォールバックも含め `LWE_FAILED` を返す。元のvolumeでmixしたPCMへgainを乗算し、muteを優先する。staged attachは音声device／stream起動前からgain 0、同期createは既定1。ゲインやミュートで無音にしても PCM は消費する。`lwe_scene_set_audio_paused` は世代を照合して PCM の消費を停止・再開する。個別stream／scriptvolumeは未完了。RustのScene gain接続は限定検証済みだが、正式300ms AV同期は未合格。

全セッションの操作を一つの描画スレッドで直列化する。同時に生存するセッションは同じ GL コンテキストを使う。GLEW の関数ポインターと機能判定はプロセスで共有されるため、セッションの生存中に別コンテキストで GLEW を再初期化しない。同じセッションを別スレッドから呼ぶとエラーになる。解放済みハンドルの使用は禁止。停止は繰り返せるが、停止後の更新・描画・プロパティ変更は拒否する。

`set_property` の名前はプロジェクトに定義されたキー。combo は選択肢のキーに完全一致させ、slider は末尾に余分な文字がない有限の数値で内部の `int` 変換範囲に収める。bool は `true`、`false`、`1`、`0`。色は RGB(A) または16進表記（`#RGB`／`#RGBA`／`#RRGGBB`／`#RRGGBBAA`）で、数値成分は単一の空白またはカンマで区切る。未知の名前や不正な値は `LWE_INVALID_ARGUMENT` を返し、設定済みの値を保持する。`set_properties` は最大4,096件・文字列合計1 MiBで、全件を検証してから適用する。

入力文字列は UTF-8、NUL を含まないポインター＋バイト長で、1文字列の上限は1 MiB。呼出中にコピーし、呼出後に入力バッファを保持しない。内部オブジェクトや返却バッファは公開しない。エラーは呼出スレッドごとに保持し、`lwe_scene_error` で呼出側のバッファへコピーする。エラー文字列は最大1023バイトへ切り詰めるため、Rust 側では UTF-8 の保証がないバイト列として扱う。例外はステータスに変換する。Rust 側の panic は呼出側で処理し、FFI 境界を越えさせない。

## ホスト管理の音声bridge

`lwe_scene_attach_managed_audio_v1(plan, options, bridge, out)` はdevice操作をホストへ委譲する追加入口。scene options は ABI 3 で `disable_particles` と `disable_parallax` を受け取る。両値は 0 または 1 とする。`hardware_decoder` は組み込み動画の hwdec、`scaling` と `clamp` は最終描画の拡縮とテクスチャの境界処理を選ぶ。attach options の版は 1。bridgeは `LWE_SCENE_AUDIO_BRIDGE_VERSION`（1）、完全一致のstruct_size、非NULL contextと全関数ポインターを要求する。検証失敗時はplanを保持し、構築開始後は消費する。bridgeをコピーしてcontextをretainし、音声無効時も検証・保持は行うがdeviceは開かない。

システム音の入力は `lwe_scene_audio_monitor_create`、`poll`、`destroy` を同じ描画スレッドで呼ぶ。GL コンテキストは不要。poll は PulseAudio の既定出力のモニターを進め、モノラルの16・32・64帯域をコピーする。通常CLIは対象 Scene 間でモニターを共有し、各 Scene のフレーム更新に帯域を渡す。

specは固定幅u32の5フィールド。native endian・interleaved F32、48kHz、stereo、512framesを要求し、取得specの完全一致を検査する。ホストがsink変換とopaque deviceを所有し、callbackへ渡すframe数は512以下、bufferはframes×2要素を保証する。取得spec不一致やopen／start失敗は回収後に `LWE_FAILED`・NULL出力となる。

順序はopen paused→renderer／streams構築→startで、初期gainは0。ホストはstartまでcallbackを呼ばない。render ownerからのopen／start／closeはprocess main threadへ同期proxyし、ホストはopen前にclose処理枠を予約する。停止完了までmainのpumpを継続し、その前にrender／control workerをjoinしない。startは先行書込みをcallback threadへ公開し、失敗を返す場合もcallbackが開始済みになり得る。vtableは例外・panic・Scene再入を禁止し、render ownerでのretain／releaseは失敗しないこと。

openの成否にかかわらず非NULL deviceはclose義務を持つ。NULLでのopen失敗はcallbackも将来のopen完了もないことをホストが保証し、結果を確定できなければホスト側でabortする。stopはstream mutexを保持せず `close_and_quiesce` を待ち、全callback終了・再発なしの確認後に元GL ownerでrenderer／streamsを破棄し、contextをreleaseする。close失敗やopen成功＋NULL deviceはuserdata等を解放せずabortする。管理serviceの生存中は、音声有効の旧create／attach／CLIを併用しない。

gain／muteは一つのlock-free atomic値で渡し、callbackのstream mutex取得失敗は無音になる。ただし既存 `AudioStream::mix` の `SDL_MixAudioFormat` 呼出と消費済みvector／dequeの解放は残るため、callbackがSDL非依存・allocator操作なしとはいえない。Rust AudioRuntimeのSDL独占契約には、main初期化後の管理device callback内で使う固定版F32 mixerだけの例外を設けた。有効・初期化済み・整列済み・非重複のbuffer、排他的destination／不変source、f32サイズの倍数のbyte長、volume 0〜128が条件であり、他formatやSDL操作全般を許可しない。根拠はsdl2-compat 2.32.68／SDL3 3.4.10に限定し、依存更新とadapter接続時に再確認する。Rust FFIの型と `Plan::attach_owned_managed_audio` は限定検証済み。mediaのgeneric open-paused／start／closeとapp bridge／ReadyPlanをdaemon mainのAudioRuntimeへ接続した。製品の音声無効 Scene は通常の staged attach を使う。音声有効 Scene は AudioClient がある場合に managed attach を使い、AudioClient がなければ要求を拒否する。同期proxyの待機も残り、native限定試験の成功は非ブロッキング・AV同期・製品フェードの合格ではない（[検証記録](rewrite/VALIDATION.md)）。

## フレームと GL

`initial_time`／`time`／`delta_time` は有限・非負の秒、`daytime` は一日の割合（0〜1）。`unix_time_ms` は Unix epoch ミリ秒（JavaScript Date の範囲 ±8,640,000,000,000,000）。create の `initial_time`／`initial_daytime`／`unix_time_ms` はスクリプト初期化から適用する。0 はそれぞれ経過時間0・午前0時・Unix epochであり、実時計への代替は行わない。

`Date.now()`、引数なしの `new Date()`、`Date()` は最新の `unix_time_ms` を読む。明示引数や `Date.parse`／`Date.UTC` は通常の Date と同じ。ローカル日時表示はプロセスのタイムゾーン設定に従う。`engine.setTimeout`／`setInterval` の遅延引数はミリ秒。これらは `time` 由来のミリ秒で進み、描画評価時に登録順で実行する。タイマーの経過時刻は逆行時に巻き戻さず、間引いた interval は1回だけ実行する。コールバック内で追加したタイマーは次回の評価まで実行しない。返却された関数でキャンセルする。カレンダー時計の補正はタイマーを進めない。CLI は経過時間に単調時計、日付に壁時計を使う。

マウス座標は出力の左下を原点とするピクセル値。更新ごとにフレーム番号が進む。同じ更新に対する複数回の render はシーン評価を再実行しない。出力は指定サイズへの stretch。FBO 0 は現在のデフォルト描画先を表す。FBO のサイズ・形式・寿命はホストが保証する。

create／update／render／stop／未停止の destroy は元の GL コンテキストを必要とする。GLEW の初期化を create 内で行う。GL 状態（FBO、viewport、program、VAO、buffer、texture、blend、depth、scissor 等）は保存・復元しない。専用の描画コンテキストを使い、ホストはその GL 状態を変更しない（FBO の作成・接続と present に必要な binding 操作を除く）。他のレンダラーと共用する場合、ホストは呼出前に GL の既定状態へ戻す。特に rasterizer discard、scissor、framebuffer sRGB は無効、polygon mode は fill、color mask は全有効とする。呼出後の状態は未規定なので、ホストの描画前にも再設定が必要。

`artwork_url` はローカル画像の絶対パスに `file://` を付けた文字列を渡し（percent encoding は行わない）、空文字列で解除する。メディア変更の購読通知は update 内で同期実行する。ABI 自身は非同期通知やキューを作らず、ホストから届いた古い世代の更新を拒否する。非同期取得を行うホストは容量制限付きキューで結果を集約し、現在の世代のスナップショットだけを渡す。stop は描画・購読・音声の所有物を破棄し、それ以降このセッションの通知を実行しない。

## CPU shader plan（stage 1）

`lwe_scene_plan_create` は `LWE_SCENE_PLAN_VERSION` と構造体サイズ、世代、project／assets、property snapshotから不変のplanを生成する。GL current・RenderContext・音声・SceneScript起動は不要。入力文字列をコピーし、独立planの生成と不変readは並行可能だが、attach／destroyは全read・convert・program-set準備の終了後に排他的に実行する。生成失敗時の出力はNULL、destroyはNULL handleを受理してポインターをNULLにする。

plan ABI 2 と Scene options の `debug` は描画診断のフラグ、対象 Object ID、除外 Object／Effect ID を渡す。配列は生成呼出中にコピーする。BaseOnly と SkipEffect は CPU 計画から反映し、attach 時に計画と異なる指定を拒否する。PassLog は native の stderr とシステムログへ出力する。システムログの1行は最大4096 bytesとする。`lwe_project_structure_create` は描画資源を準備せずに Project を読み、`lwe_scene_plan_copy_structure` で StringPrinter の結果をコピーできる。Rust CLI の `--dump-structure` は CPU ワーカーの結果を stdout に返す。

Rust CLI で C++ Scene を使う経路は `lwe_scene_plan_create_with_packages_v1` に LWMP と PKG 検索コールバックを渡す。コールバックはマウント ID とルート相対の名前に対し、検証済みのファイル記述子・絶対オフセット・長さを返す。記述子と userdata は plan の破棄まで、attach 後は Scene の破棄まで有効に保つ。native は範囲を検査して `pread` で読む。Rust の既定 TEX 準備も同じ索引を使う。

Effect 表の FBO 行では、LWMP フラグの bit 14 により `fit` を u32 で追加する。bit 15 が立つ場合は続けて幅・高さを各 u32 で追加する。この場合、固定寸法のない行には `(0, 0)` を書く。未指定の `fit` は 0 とする。各ビットの追加フィールドは、同じパケットのすべての FBO 行に書く。

LWMP v14〜v23 の型付き情報は `lwe_scene_plan_create_with_meshes_v1` でも渡せる。v23 は生成 Bloom Image の共通設定、Effect と Image 定義を末尾に追加する。[パケット生成](../crates/scene/src/evaluation/mesh_packet.rs) v22 はシーン共通の `general.zoom` を型付き設定として末尾に追加する。v21 の Scene オブジェクト行は共通設定の後に Camera の zoom の有無と、存在する場合は型付きの設定を置く。zoom を同じオブジェクトのタイムラインの親にできる。v20 は生成 Bloom の Model を Image Model 表の末尾に置き、通常のオブジェクト数をスロットに使う。対応する Effect と参照 Material は既存の表に含める。v19 は埋め込み形式ワードの bit 30 でアップロード時の復号を示す。TEX 行は検査済みの実画像寸法と符号化 mipmap を持ち、動画との併用を拒否する。1 TEX の RGBA 展開は合計 64 MiB まで。追加 TEX の ABI でも受理する。v18 は native がアップロードする Image 主 TEX の形式表を bit 11 で示し、パケット末尾に論理名と形式を置く。v17 はマーカーのないパペットクリップの長さと再生方式も渡す。v16 は Particle グリッドの各行の末尾に TEX 形式を u32 で追加する。値 `0xfffffffe` は形式未指定で、`0xffffffff` は TEX の UNKNOWN を表す。TEX 行の画像数は v15 と同様に明示する。v15 は TEX 行の画像数を常に明示し、アニメーション指定のない複数画像を扱う。v14 は外部 Particle の参照名を型付きで渡し、オブジェクト行から JSON を除く。v13 はインライン・外部 Particle 定義のヘッダーと子の参照・設定を含め、定義全体を型付きで渡す。v12 はインラインと外部 Particle 定義の初期化子と演算子を型付きで渡す。v11 はインラインと外部 Particle 定義のレンダラー設定と制御点を型付きで渡す。v10 はインラインと外部 Particle 定義のエミッターを型付きで渡す。v9 はルート Particle の変換、可視性、instance 上書きを型付きでオブジェクト行に追加する。v8 は Sound の音源リスト、再生方式、初期無音フラグを型付きでオブジェクト行に追加する。v7 は Image の描画設定、パペットレイヤー、instance テクスチャを型付きでオブジェクト行に追加する。v6 は Text の文字列、スクリプト設定、フォント、寸法、配置を型付きでオブジェクト行に追加する。v5 は Scene の Image エフェクトとパス上書きをオブジェクト行に追加する。v4 は作者指定 Material の定数に、共通設定と同じ型付き表現を使う。v3 はカメラ・全体設定と共通オブジェクト設定のタイムラインを、再生設定・リンク名・イベントのフレーム番号と JSON ペイロードで渡す。補間キーは Rust が評価する。 型付きタイムラインのフラグ bit 4 は準備済みのイベント順を示す。イベント行はフレーム昇順と同フレームの記述順で並ぶ。往復再生では続けて終端フレーム未満のイベント数だけ u32 の行インデックスを置く。復路はフレーム降順で、同フレームの記述順を保つ。bit 4 なしの旧形式を読み込める。bit 4 付きのデータには対応する native デコーダーが必要。パケットは既知 MDL のメッシュ、作者順のオブジェクト ID、生成順と依存先のスロット、任意の Particle グリッドとパペットのイベント表を含む。主 Particle のグリッドは bit 0、子のグリッドは bit 2 で示す。bit 3 の Image Model 表は作者順のオブジェクトスロットと、Rust が検証した Model の参照名・属性を渡す。bit 4 の Material 表は解決済みのパスを論理名ごとに渡す。続いて bit 5 の Effect、bit 6 の Project、bit 7 のカメラ・全体設定、bit 9 のオブジェクト、bit 10 の外部 Particle 定義、bit 8 の Image TEX の順にメッシュ行の前に置く。オブジェクト表は共通設定と型固有の設定を持つ。Rust が確定した文字列は空白の有無にかかわらず型タグ7で渡す。旧パケットの型タグ8は従来の文字列変換を使う。TEX は論理名、形式・フラグ・寸法、展開済み mipmap と任意のアニメーション表、埋め込み画像の実画素寸法を持ち、attach 時にセッションへ移す。動画 TEX は先頭画像の mipmap に符号化ストリームを渡す。TEXS がある場合は後続画像を寸法と長さ0の mipmap 各1件として渡せる。B4 の動画 indicator は埋め込み形式ワードの bit 31 で示す。bit 8 または bit 11 付きのパケットは128 MiBまで、その他は32 MiBまで。シェーダー定数の設定は native がプロジェクトのプロパティへ接続する。子の行は親のオブジェクトスロットと、定義内の作者順インデックスを並べたパスで識別する。メッシュ行は作者順で、ID・論理 MDL 名・ダイジェストと頂点数を対応付ける。イベント表はフラグ bit 1 が立つ場合にメッシュ行の後に置き、Image ID、クリップ ID、長さ・再生方式、イベントの秒位置と文字列を渡す。元 MDL は Rust が読み、native は取り込んだメッシュを評価器のポーズで描く。LWMP v1 と同期 CLI は従来のオブジェクト生成順の経路を使う。

`lwe_scene_plan_count` で件数を取得し、`lwe_scene_plan_copy_variant` で世代・pass ID・variant ID・補正済みvertex／fragment・変換条件・接続宣言をUTF-8 JSONとして呼出側へコピーする。`default_texture_files` には両ステージのプリプロセス後の既定 TEX 論理名が入る。NULL／容量0で必要長（NUL込み）を問い合わせ、容量不足はバッファを変更せず `LWE_BUFFER_TOO_SMALL` を返す。エラーは `lwe_scene_error` で取得する。接続宣言はactive reflectionではなく、variant IDだけではcompiler／toolchain版を含むcache keyにならない。

`lwe_scene_plan_add_textures_v1` と `lwe_scene_plan_add_texture_segments_v1` は attach 前の plan を排他的に借用し、同世代の TEX 専用 LWMP v2・v15・v19 を取り込む。パケットは 128 MiB までで、bit 8 だけを立て、オブジェクトとメッシュの件数をともに0にする。既存 TEX と名前が重複する場合は追加を拒否する。

通常 Rust 経路では、初回の枠を超えた TEX とシェーダー既定 TEX を準備ワーカーが個別に読み、`lwe_scene_plan_add_texture_segments_v1` で渡す。パケットには単体 TEX のメタデータを置き、長さ0を含めて mipmap ごとに記述順でスライスを渡す。スライスの合計は 1 GiB まで。Rust は読込・展開に必要な領域と、転送時に重なるコピーを共有 CPU 予算に計上する。native は各スライスの長さ・件数を照合し、呼出中に内容をコピーする。コピーの予約は Scene の破棄まで保持する。

入力は1文字列1MiB・property4096件・文字列総量8MiB、出力はvariant4096件・source各stage4MiB／総量64MiB・JSON総量256MiBを上限とする。展開行・token・宣言数の詳細上限はヘッダーを正本とする。入力総量は読込前に検査するが、source上限は読込後の検査であり、既存asset全量読込・TEX全mipmap decodeを含む処理全体の容量保証ではない。

stage1は解析・variant列挙までを担い、後続の変換・借用は次のAPIで行う。

## CPU変換と完成programの借用（stage 2）

`lwe_shader_compiler_identity` をcache照会前に取得し、CPU cache keyを `(variant_id, compiler_identity)` とする。identityにはcompiler forkと変換pipelineのsource識別を含む。GL不要の `lwe_scene_plan_convert` は一組のsourceを変換し、不透明なconversionを返す。`lwe_shader_conversion_copy` で変換済みvertex／fragment、source／connection digest、compiler reflection、出力条件を含むJSONをコピーし、`lwe_shader_conversion_destroy` で解放する。cache hitでは保存JSONを再利用できる。copy／identityはNULL／0でNUL込み必要長を返し、容量不足はバッファを変更しない。`lwe_string.size` に渡すJSON長はNULを除く。conversion JSONは32MiB以下。

ホストworkerが共有contextでvertex／fragmentをcompile・linkし、全active uniform／attributeのdriver上の名前（`[0]`を含む）・GL型・配列長・locationをJSONへ記録する。fence／flush／client-waitを準備側で完了してから公開し、C++のGLEWを並行再初期化しない。`lwe_completed_program.struct_size` は構造体サイズと完全一致し、配列strideは固定。変換JSONとGPU reflection JSONを各recordへ渡す。

GL不要の `lwe_scene_program_set_prepare` は全pass／variantの一意な充足、世代・share group、digest・接続型を検証し、そのplan個体に結び付く不変handleを返す。JSONは各32MiB・総量256MiB以下をparse前に検査し、入力バッファは戻り後に解放できる。digest等の検査は真正性を保証しないため、呼出側は自己検証済みの変換結果または信頼済みcache metadataを渡す。setはGL programを所有しない。attach中は保持し、戻り後に `lwe_scene_program_set_destroy` で解放する。destroyは使用と排他にする。

`lwe_scene_attach` は元の描画contextをcurrentにし、planとsetへ排他的にアクセスして呼ぶ。optionsは `LWE_SCENE_ATTACH_VERSION`、外側struct_sizeは現構造体以上、内側scene.struct_sizeは完全一致、世代はplanと一致させる。sceneのパスは使わずplanの解析済み資源を消費する。検証失敗ではplanを保持するが、検証後の構築開始時に消費してNULL化し、その後の構築失敗でも戻さない。失敗時のScene出力はNULL。shader／model／font は準備済み資源を使う。取り込んだ TEX は GPU 転送時に使い、それ以外の TEX は native が展開・転送する。

attachはJSON parse・source hash・reflection JSON生成を行わず、実GL programのlink／completion・reflectionの双方向一致を検査し、暗黙fragment出力は位置0、明示locationは宣言値と照合する。GLuintだけではsourceやshare groupを証明できないため、ホストは再利用しない非ゼロgroup IDと対応sourceから作った不変programを保証する。completion query非対応環境の完成確認もホストの責任。C++はborrowed programを再link・削除せずcompile待機もしない。ホストはattach前からstop／destroyまたは失敗cleanupの完了まで使用参照を保持し、その後に解放する。共通programを複数Sceneで借用できるが、直列化したrenderer呼出外でuniformを変更しない。

通常uniformはdrawごとに設定し、変更したuniform／配列要素は初期値へ復元する。既知のshader selector propertyは値検証・変更前に `LWE_REPREPARATION_REQUIRED` を返すため、新snapshot／世代で準備して差し替える。SceneScript制御のselectorはattachで明示拒否し、通常の計画済みtext scriptingは維持する。

旧同期createは比較・旧CLI用に残る。RustのCPU準備・GPU cache・使用参照は単一出力のmanaged音声CLI Scene backendまで接続し、Scene準備・描画のCPU／GPU予算を共有する。全体予算の一体化・動的更新は未完了。通常CLIの通し検証は隔離nested niri・private音声sinkの単一出力で成功したが、必須環境全体の受け入れは未完了。製品準備へ同期create fallbackを追加しない。動画TEX／MP4のlegacy libmpv内部shader処理は借用経路のcompileゼロ検証に含まれない。

## Rust フレーム評価器の登録

初回描画前に、Scene の所有スレッドで `lwe_scene_set_evaluator_v1` を一度呼ぶ。登録には構造体サイズの完全一致、`LWE_SCENE_EVALUATOR_VERSION`（7）、Scene と同じ世代、LWET v2 のアセットレイアウトと評価 callback が必要。native はレイアウトをコピーし、作者順のオブジェクト ID・親・種類や Image のレイヤー構成を照合する。パペット付き Image は初期化時に保持した MDL の SHA-256 と頂点数を照合する。クリップがないパペットの頂点列はレイアウトに含め、Scene の寿命中保持する。登録時の MDL 再読込はない。

レイアウト行のパペット種別は 0 がパペットなし、1 がフレームごとの頂点列、2 が登録時の固定頂点列。種別 2 の行は、レイヤー属性の直後に頂点数分の XYZ 座標を持つ。座標はリトルエンディアンの有限な f32 で、Z はゼロ。

callback は描画中に所有スレッドで同期実行する。入力は読み取り専用の LWET v7 kind 3、出力は同じ入力に対応する LWET v7 kind 2。出力にはクリップを持つパペットの頂点列を含める。登録済みの頂点列を持つ Image の出力行では、姿勢フラグと頂点数を 0 にする。成功時は `LWE_OK` を返し、`output_size` に `output_capacity` と同じ正確なバイト数を書く。入出力領域とサイズの書込先は native が所有し、呼出中だけ有効。callback と userdata は stop／destroy 完了まで有効に保つ。同一 Scene の API への再入、例外、FFI 境界を越える unwind は禁止する。Rust wrapper は panic を失敗に変換し、その callback の再実行を拒否する。

native はプロパティ反映と通常の SceneScript tick の後に作者順のローカル値を渡す。SceneScript の `applyUserProperties` は初回にプロジェクトの設定値を受け取り、その後は前回の通知から変更されたキーと最新値を受け取る。プロパティ通知、タイムラインイベント、スクリプトの `update` の順に処理する。通知と `update` はレイヤーの記述順で処理し、同じレイヤーのプロパティスクリプトには名前順で通知・イベントを渡して `update` を実行する。専用 Text はこの順の `text` に位置する。後続のスクリプトは先行スクリプトの書き込みを読める。パペットの時刻はプロパティ通知後に各レイヤーで進める。入力はそのクリップ時刻を渡し、姿勢をイベント区間の終点で評価する。Text の通知、イベント配送、スクリプトの更新は可視性に依存しない。入力の各行は、位置・拡大率・回転・可視性・不透明度・カメラ倍率ごとに開始時停止トラックの経過秒とスクリプト書き込みの有無を持つ。結果は不透明度と、描画に使うカメラ倍率・XYZ 座標・単位クォータニオン・選択フラグを含む。Scene ID・世代・frame ID・revision・レイアウトダイジェストが一致した場合に採用する。各フレームでは全スクリプトの更新後に revision 0 の入力を一度評価し、同じ結果を全レイヤーの描画に使う。

通常CLIは最初の描画前に `lwe_scene_set_timeline_event_selector_v1` を登録する。native は有効なトラックの経過時刻と準備済みのイベントフレーム列を渡す。Rust が次のカーソル位置と配送対象の連続範囲を返し、native がレイヤー間の時刻順をそろえて SceneScript を呼ぶ。ループの時計の刻みが周期以上の場合は、配送時刻を f32 に丸める前に経過時刻と比較する。

Image エフェクト可視性のキーがある場合、LWMP ヘッダーの bit 13 が、可視性タイムラインに bit 5 を使うことを示す。bit 5 は Rust が補間用に準備したトラックに付く。通常 CLI は `lwe_scene_set_effect_visibility_evaluator_v1` も登録する。native は開始済みのトラックについて、Image ID、作者順のエフェクト番号、経過秒、現在の可視性を渡す。結果があれば描画パス選択に使う。SceneScript が可視性に書き込んだ場合はその値を優先する。

callback の失敗や不正パケットは描画エラーとなり、評価結果を破棄する。同じフレームの再描画は拒否するため script も再実行しない。通常の評価エラーは次の `lwe_scene_update_frame` 後に回復できる場合がある。登録済み Scene で旧フレーム評価へ切り替える経路はない。既存 native の初期資源生成は残る。

通常再生は `lwe_scene_set_particle_evaluator_v1` で Particle 評価器も初回描画前に登録する。箱と球のエミッターは発生率、経過時間、前回の端数、空き数、音声帯域を渡し、次の端数と発生数を受け取る。vortex は同じ入力契約で音声応答を取得する。callback は所有スレッドで同期実行し、登録と再入の制約は Scene 評価器に従う。`step` は加齢と寿命判定、位置・速度・回転・角速度を評価する。版7では、解決済みの制御点、音声応答、速度設定などを `force` に載せ、引力・渦・乱流による速度更新も `step` で評価する。`curve` は、粒子の初期値と寿命の経過率から透明度・大きさ・色を計算する。`oscillate` は評価済みの周波数・位相と現在の基準値から、透明度・大きさまたは位置の差分を計算する。`initialize` は版8で追加した。作者順に生成した乱数から初期値を返し、C++ が粒子へ適用する。版10では箱・円盤・球の発生位置も評価する。C++ が単位乱数と距離・方向・符号を渡し、Rust がエミッター原点からの差分を返す。版11では、速度と位相を含む初期化の抽選範囲も渡す。Rust が単位乱数を作者指定の範囲へ写し、粒子の初期値や球エミッターの外向き初速を返す。振動の周波数・倍率・位相は初回評価時に同じ方法で初期化する。`events` と `follow` は動的な子の生成判定と親の最終位置を返す。C++ は子の生成・停止と死亡粒子の除去を行う。

Image のアニメーション TEX は `lwe_scene_set_texture_animation_evaluator_v1` を通じて Rust がフレームを選ぶ。描画オブジェクトの周期と、実際に束縛した TEX のフレーム長を渡す。[評価と境界の試験](../crates/scene/tests/evaluation_texture.rs)

通常 CLI は `lwe_scene_set_particle_animation_evaluator_v1` で Particle のスプライト再生位置の評価器を登録する。native はフレーム数、Sequence のモード値、倍率、各粒子の経過時間と寿命を渡す。Rust がフレーム位置を返し、native が寿命に達した粒子を取り除く前に反映する。Random frame は出生時に native が連続値の位相を一度抽選し、描画へ渡す。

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
