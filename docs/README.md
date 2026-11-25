# ドキュメント

開発環境の準備は [DEVELOPMENT.md](DEVELOPMENT.md) を参照する。

| 文書 | 用途 |
| --- | --- |
| [アーキテクチャ](ARCHITECTURE.md) | Rust 移行後の設計・責務・操作契約の正本。実装済みを意味しない |
| [実装計画](rewrite/PLAN.md) | P0〜P6 の作業順序と段階別完了条件 |
| [機能別の移行計画](rewrite/plan/README.md) | コンポーネントごとの実装状況・残作業・性能調査 |
| [受け入れ条件](rewrite/ACCEPTANCE.md) | 検証ケース、必須環境、資源予算と合否閾値 |
| [検証記録](rewrite/VALIDATION.md) | 実施済みの試験、証拠と未検証範囲 |
| [Wallpaper Engine との互換性調査](rewrite/COMPATIBILITY.md) | 現行 Linux 版で確認した差と、本体との照合が必要な挙動 |
| [Issue 台帳](rewrite/ISSUES.json) | 採用・除外・Closed の履歴と判断根拠 |
| [シーン C ABI](SCENE_ABI.md) | 現行 C++ シーン API の契約 |

Issue 台帳は `tools/sync_rewrite_issues.py` の既定の入出力先。同期で取得した項目は、計画の選別条件に従って採否を判断する。台帳内の過去の記録は原文を保持しているため、旧パス `docs/REWRITE_PLAN.md` は [実装計画](rewrite/PLAN.md)、`JSON_FORMAT.md` は [シーン JSON](formats/SCENE.md) と読み替える。

## 形式資料と過去の調査

- [シーン JSON](formats/SCENE.md)：camera、general、オブジェクトの形式資料への入口。
- [MDL](formats/rendering/MDL_FILES.md)、[TEX](formats/textures/TEXTURE_FORMAT.md)：解析した範囲の形式資料。完全な仕様ではなく、対応状況は現行パーサーを確認する。
- [OS Waves の調査](investigations/OS-Waves.md)：当時の描画差の記録。現在の不具合一覧とは区別する。

`images/` はリポジトリの README が参照する画像を保持する。
