# Scene 準備時の CPU 予約

Scene の準備は、読込・JSON・MDL・PKG 索引などに 232 MiB を先に予約する。TEX は読み込み・展開の直前に必要分を追加し、候補の処理後は保持する画像データの分だけ残す。これらの値はアプリの追跡予算を表す。[準備開始時の予約](../../../../crates/app/src/render/scene_evaluation.rs)・[TEX の追加予約](../../../../crates/scene/src/input/texture_resolve.rs)

旧実装は TEX 用の上限も含め、素材の規模にかかわらず 352 MiB を先に予約していた。2026-11-29 の headless Sway／Mesa の3出力試験では、上限 256 MiB で 160×96 の Scene への切替が拒否された。全出力の画素、セッション ID、保存割当は維持された。[切替と設定変更の回帰試験](../../../../tests/rewrite/test_daemon_reassignment.py)

2026-12-02 に同じ3出力構成で、フェードなしの壁紙切替を上限ごとに12回比較した。256 MiB での成功数は変更前0件、変更後12件だった。2 GiB では両方とも12件成功し、CLI の完了時間の中央値は107.0 → 104.8 ms。試行範囲は重なった。

大容量 TEX を含む作品の準備時間とプロセスのピークメモリは引き続き測定対象とする。[予算の実装・試験](../../../../crates/resources)・[TEX 準備での測定](../../../rewrite/VALIDATION.md#p3--mipmap-合計-256-mib-超の-tex2026-11-19)
