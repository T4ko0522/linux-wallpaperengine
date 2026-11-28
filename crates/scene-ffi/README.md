# scene-ffi

CPU plan・変換・program-set検証・完成program借用attachを提供し、Rust から C++ Scene を利用するクレート。GLコンテキスト・FBO・presentはホストが所有する。`CurrentContext::borrow_current` のunsafe事前条件と `Scene::render` のFBO条件を満たす必要がある。guardはGLを作成・検出しない。全Sceneを破棄してからguardとホストのGLを解放する。

ビルドには、同じリビジョンの CMake ターゲット `scene-native` が生成する `libscene-native.so` が必要。開発シェルで `cmake --preset dev` を実行してから次のコマンドを使う。

```sh
cmake --build build/dev --target scene-native
export LWE_SCENE_NATIVE_LIB_DIR="$PWD/build/dev/lib"
export LD_LIBRARY_PATH="$LWE_SCENE_NATIVE_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo test -p wallpaperengine-scene-ffi --locked
cargo clippy -p wallpaperengine-scene-ffi --all-targets --locked -- -D warnings
cargo fmt -p wallpaperengine-scene-ffi -- --check
```

Nix packageは `LWE_SCENE_NATIVE_LIB_DIR=${scene}/lib` を設定し、そのnative packageをリンク・実行時依存へ含める。`build.rs` はCMakeを実行せず、共有ライブラリを自動探索・ビルドしない。RPATHは最終リンク／Nixのfixupで設定する。テスト時はloaderが同じライブラリを解決できる環境が必要。ソースには本crateとroot Cargoファイル、layout検査用の `include/wallpaperengine/scene.h` を含め、C11コンパイラを用意する。

`--lib` はcallback境界、`--test text` は文字列検証、`--test native` は実ライブラリのGLなし失敗経路、`--test layout` はCヘッダーと全フィールドの配置・サイズ・型、関数型、定数の照合。native未供給はビルドエラーになり、テストをskipしない。クロスコンパイル時のlayout検査には対象バイナリを実行できる環境が必要。

`Plan` と `Conversion` は Send/Sync。`CompletedProgram::borrow` のunsafe契約で、hostのprogram所有・変換元・共有グループ・完了同期を保証する。`desktop-diagnostics` を指定しない既定検証ではplatform／glow／serde_jsonをビルドしない。既存desktop比較診断も同featureが必要。

CPUで作った `ProgramSet` は入力JSONを保持せず、attach後のSceneがhost leaseの借用寿命を保持する。`AttachError::plan` は検証失敗ならSome、消費後の構築失敗ならNone。shader selector変更は `ErrorKind::RepreparationRequired` を返す。

`--test staged` はCPU worker・所有・コピー境界、`--features desktop-diagnostics --test staged_desktop -- --ignored --nocapture --test-threads=1` は明示実行するXwayland診断。後者はplatformの信頼済み `LWE_EGL_LIBRARY` をビルド時に指定し、`tests/staged_observer.cpp` をGLEW／GL／dl付き共有ライブラリへコンパイルして `LD_PRELOAD` で指定する。テスト準備だけがGL programをコンパイルし、製品attachは同期compileへfallbackしない。旧 `CurrentContext::create` は比較用。`stop()`／`destroy()`成功後もScene自体をdropするまでRustのlease借用は残り、AttachErrorがsetを保持する間も同様。製品は GPU ワーカーで program を準備し、キャッシュの lease と native 寿命ガードを Scene の破棄まで保持する。音声有効の Scene にはセッションのゲインを渡す。
