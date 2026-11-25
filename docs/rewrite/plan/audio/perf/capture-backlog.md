# システム音のキャプチャ遅延

音に合わせて動く Scene では、取り込みが遅れると描画に古い周波数帯が渡る。現行 Pulse 録音の要求値は1ブロック100ms、最大長はそのブロックに7.5秒を加えた約7.6秒である。共有モニターは15ms 以内の再ポーリングを抑える。いずれも設定・コード上の値で、端から端までの実測遅延は未確定。[録音器](../../../../../src/WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.cpp) · [共有モニター](../../../../../crates/app/src/render/scene_backend.rs)

通常 CLI の左右チャンネルへの反応・無音との対照・セッション切替時の解放は検証済み。#659 の10ms／750ms 条件と現行設定を同じ入力で比較し、長時間再生時のキュー量と周波数帯が画面に反映されるまでの遅延を測る。[キャプチャ試験](../../../../../tests/rewrite/test_scene_audio_capture.py) · [#659 の再監査](../../../VALIDATION.md#残件の再監査2026-11-15)
