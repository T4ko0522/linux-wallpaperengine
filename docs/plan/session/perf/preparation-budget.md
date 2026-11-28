# Scene 準備時の CPU 予約

Scene の準備は素材の規模にかかわらず、読込・JSON・MDL・TEX・PKG 索引などの上限を合算した 352 MiB を先に予約する。旧壁紙や他出力が CPU 予算を使っていると、小さい Scene でも準備開始時に拒否される。この値はアプリの追跡予約であり、実際のヒープ使用量は別途測る。[予約の計算と開始処理](../../../../crates/app/src/render/scene_evaluation.rs)・[予算の契約](../../../rewrite/ACCEPTANCE.md#容量設定耐久性)

2026-11-29 に headless Sway／Mesa の3つの独立出力で通常 CLI を試した。既存3セッションを再生中に上限を 256 MiB へ変更すると、160×96 の小さな Scene への切替が `load_failed` で拒否された。全出力の画素、セッション ID、保存割当は維持された。上限を既定の 2 GiB に戻すと、指定した出力だけが切り替わった。[切替と設定変更の回帰試験](../../../../tests/rewrite/test_daemon_reassignment.py)

素材や準備段階ごとに確保する案は未検証。小さい Scene と大容量 TEX について、同じ上限と複数出力で切替の成否、予約のピーク、PSS、準備時間を比較する。途中で追加予約に失敗した場合の返却と旧壁紙の継続も確認する。[予算の実装・試験](../../../../crates/resources)・[TEX 準備での測定](../../../rewrite/VALIDATION.md#p3--mipmap-合計-256-mib-超の-tex2026-11-19)
