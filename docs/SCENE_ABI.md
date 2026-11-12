# シーン C ABI v1

`include/wallpaperengine/scene.h` を C または Rust FFI から利用する。シンボルは既存の `linux-wallpaperengine-lib` に含まれ、CLI と同じ `CScene` を呼ぶ。対象は Scene。Web と Video はこの ABI に含めない。

## 所有権と呼出順

1. ホストが OpenGL 3.3 以上のコンテキストを作り（Debug ビルドでは GL_KHR_debug も必要）、描画スレッドで current にする。
2. `lwe_scene_create` にプロジェクト／共通アセットのディレクトリ、出力サイズ、世代番号、音声設定、GL 関数解決 callback と userdata を渡す。callback は同スレッドで同期呼出される。userdata は stop 完了まで有効に保ち、callback からの再入・例外・panic は禁止する。ABI バージョンと各構造体の `struct_size` はヘッダーに一致させる。失敗時の出力ハンドルは NULL。
3. `lwe_scene_update_frame` に時刻・入力・メディア・FFT のスナップショットを渡し、`lwe_scene_render` で借用 FBO に描く。present はホストが行う。`resize` は描画先のサイズ。`set_property` は文字列でプロパティ値を更新する。
4. 最後の出力を外すときも、元のコンテキストを current にして `stop`、`destroy` の順に呼ぶ。その後でホストの FBO とコンテキストを破棄する。`destroy` は停止を内包し、ハンドルを NULL にする。

音声出力を要求してもデバイスを開けない場合は、CLI と同様に音声を省略してシーンを生成する。

全セッションの操作を一つの描画スレッドで直列化する。同時に生存するセッションは同じ GL コンテキストを使う。GLEW の関数ポインターと機能判定はプロセスで共有されるため、セッションの生存中に別コンテキストで GLEW を再初期化しない。同じセッションを別スレッドから呼ぶとエラーになる。解放済みハンドルの使用は禁止。停止は繰り返せるが、停止後の更新・描画・プロパティ変更は拒否する。

`set_property` の名前はプロジェクトに定義されたキー。combo は選択肢のキーに完全一致させ、slider は末尾に余分な文字がない有限の数値で内部の `int` 変換範囲に収める。bool は `true`、`false`、`1`、`0`。色は RGB(A) または16進表記（`#RGB`／`#RGBA`／`#RRGGBB`／`#RRGGBBAA`）で、数値成分は単一の空白またはカンマで区切る。未知の名前や不正な値は `LWE_INVALID_ARGUMENT` を返し、設定済みの値を保持する。

入力文字列は UTF-8、NUL を含まないポインター＋バイト長で、1文字列の上限は1 MiB。呼出中にコピーし、呼出後に入力バッファを保持しない。内部オブジェクトや返却バッファは公開しない。エラーは呼出スレッドごとに保持し、`lwe_scene_error` で呼出側のバッファへコピーする。エラー文字列は最大1023バイトへ切り詰めるため、Rust 側では UTF-8 の保証がないバイト列として扱う。例外はステータスに変換する。Rust 側の panic は呼出側で処理し、FFI 境界を越えさせない。

## フレームと GL

`initial_time`／`time`／`delta_time` は有限・非負の秒、`daytime` は一日の割合（0〜1）。`unix_time_ms` は Unix epoch ミリ秒（JavaScript Date の範囲 ±8,640,000,000,000,000）。create の `initial_time`／`initial_daytime`／`unix_time_ms` はスクリプト初期化から適用する。0 はそれぞれ経過時間0・午前0時・Unix epochであり、実時計への代替は行わない。

`Date.now()`、引数なしの `new Date()`、`Date()` は最新の `unix_time_ms` を読む。明示引数や `Date.parse`／`Date.UTC` は通常の Date と同じ。ローカル日時表示はプロセスのタイムゾーン設定に従う。`engine.setTimeout`／`setInterval` の遅延引数はミリ秒。これらは `time` 由来のミリ秒で進み、描画評価時に登録順で実行する。タイマーの経過時刻は逆行時に巻き戻さず、間引いた interval は1回だけ実行する。コールバック内で追加したタイマーは次回の評価まで実行しない。返却された関数でキャンセルする。カレンダー時計の補正はタイマーを進めない。CLI は経過時間に単調時計、日付に壁時計を使う。

マウス座標は出力の左下を原点とするピクセル値。更新ごとにフレーム番号が進む。同じ更新に対する複数回の render はシーン評価を再実行しない。出力は指定サイズへの stretch。FBO 0 は現在のデフォルト描画先を表す。FBO のサイズ・形式・寿命はホストが保証する。

create／update／render／stop／未停止の destroy は元の GL コンテキストを必要とする。GLEW の初期化を create 内で行う。GL 状態（FBO、viewport、program、VAO、buffer、texture、blend、depth、scissor 等）は保存・復元しない。専用の描画コンテキストを使い、ホストはその GL 状態を変更しない（FBO の作成・接続と present に必要な binding 操作を除く）。他のレンダラーと共用する場合、ホストは呼出前に GL の既定状態へ戻す。特に rasterizer discard、scissor、framebuffer sRGB は無効、polygon mode は fill、color mask は全有効とする。呼出後の状態は未規定なので、ホストの描画前にも再設定が必要。

`artwork_url` はローカル画像の絶対パスに `file://` を付けた文字列を渡し（percent encoding は行わない）、空文字列で解除する。メディア変更の購読通知は update 内で同期実行する。ABI 自身は非同期通知やキューを作らず、ホストから届いた古い世代の更新を拒否する。非同期取得を行うホストは容量制限付きキューで結果を集約し、現在の世代のスナップショットだけを渡す。stop は描画・購読・音声の所有物を破棄し、それ以降このセッションの通知を実行しない。

## 検証

`scene-script-clock` は QuickJS で Date とタイマーを検証する。`scene-abi-render` はホスト時計を読むテキスト、借用 FBO の画素・リサイズ、停止後の操作拒否、コンテキストの破棄・再生成を確認する。

`scene-abi-media` はアルバムアートの未提供・追加・解除・再追加と、同じ GL コンテキストでの複数セッションを検証する。

`scene-abi-lifecycle` は画像・テキスト・パペット／エフェクト・未発火タイマーを持つテキスト・シェーダー生成失敗の5ケースを各16回実行する。buffer／VAO／texture／FBO／shader／program の生成と削除を追跡し、stop／destroy 後に GL 名が残らず、借用 FBO／texture が有効なことを確認する。シーンより長生きする MediaSource から破棄後に通知する検査も含む。

```sh
cmake -S . -B build/dev -DBUILD_TESTING=ON -DWALLPAPER_SANITIZE_LIFECYCLE=ON
cmake --build build/dev --target scene-abi-contract scene-abi-render scene-abi-media scene-script-clock-test scene-abi-lifecycle scene-abi-lifecycle-sanitized
ctest --test-dir build/dev -R '^(scene-abi-|scene-script-clock)' --output-on-failure
```

描画テストには GLFW が使える表示環境が必要。GLFW 3.4 以上では `LWE_TEST_GL_PLATFORM=x11` または `wayland` でバックエンドを明示できる。省略時は GLFW の既定選択を使い、選択されたバックエンドと GPU を標準出力へ記録する。

sanitized ターゲットはテスト・SceneScript のホストオブジェクト・TextureCache を ASan／UBSan で計装し、プロセスの割り当てを LSan で検査する。レンダラー全体のアクセス検査やドライバー内部のメモリ測定ではない。ソフトウェア描画の隔離環境で実行する。
