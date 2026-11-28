# SceneScript

SceneScript は壁紙の JavaScript を実行し、プロパティ変更、タイマー、フレームイベント、音声・メディア入力をレイヤーの状態へ反映する。

- **入力・計算**　Rust はスクリプトの設定値・参照を読み込む。現在のホストは C++ と QuickJS-NG で、モジュールをロードし、初回のプロパティ値と変更されたキーを通知する。Image・Text のプロパティスクリプトの呼出順を原版と限定照合済み。[設定の入力試験](../../../../crates/scene/tests/input_scene_settings.rs) · [ホスト](../../../../src/WallpaperEngine/Scripting/ScriptEngine.cpp) · [原版と通常 CLI の検証](../../VALIDATION.md#scenescript-のプロパティ通知とタイムライン入力2026-11-14)
- **状態管理と描画への反映**　JS 値・モジュール・購読は C++ セッションが所有する。プロパティ通知と[タイムライン](../timeline/README.md)・[Puppet](../puppet/README.md) のイベント配送に続き、登録済みのスクリプト付きレイヤーを作者順に更新する。Rust 評価器は同じフレームの更新後の値を読み、描画へ渡す。スクリプト付きの壁紙にはこの C++ 経路を使う。rquickjs は Rust 側でホストを試作する場合の候補で、ホスト変更の要否は未判定。[レイヤーの走査](perf/visit-scripted-layers.md) · [Scene ABI](../../../SCENE_ABI.md) · [Rust 評価器の登録](../../../../crates/app/src/render/scene_evaluation.rs)

曲情報、再生状態、再生位置・曲長、サムネイルは変化に応じて個別に通知する。サムネイルの通知には画像から抽出した配色を含める。[メディア通知](../../../../src/WallpaperEngine/Scripting/ScriptEngine.cpp#L1305) · [配色の抽出](../../../../src/WallpaperEngine/Render/AlbumTexture.cpp#L23)

Vec2／3／4 の成分・メソッド・不正入力と readonly 設定の例外は、描画を伴わない JS 試験で確認する。画像の `getTextureAnimation()` は個体時計の再生・停止・フレーム指定・速度と共有時計への復帰を描画側へ渡す。[JS 試験](../../../../src/WallpaperEngine/Scripting/Testing/Vector.cpp) · [時計の試験](../../../../src/WallpaperEngine/Scripting/Testing/TextureAnimation.cpp)

[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
