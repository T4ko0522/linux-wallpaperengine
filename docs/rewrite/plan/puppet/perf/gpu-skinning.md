# スキニングの GPU 移管

現行は CPU 評価器がスキニング後の全頂点を生成し、描画側が変更時に転送する。[CPU 評価](../../../../../crates/scene/src/evaluation/puppet.rs) · [転送](../../../../../crates/app/src/render/puppet_draw.rs)

P4 の CPU 実装を固定し、1画面と3画面で頂点数・骨数・レイヤー数ごとに計算時間と転送量を分けて測る。そこが負荷の原因と確認できた場合に GPU 版を比較する。Effect 合成順・変形範囲・画素を保ち、CPU と GPU の時間・メモリを合わせて判定する。GPU 移管の効果は未計測。[測定条件](../../../ACCEPTANCE.md)
