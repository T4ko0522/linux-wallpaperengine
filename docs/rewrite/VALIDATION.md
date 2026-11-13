# Rust rewrite 検証記録

2026-11-14 更新。[実装計画](PLAN.md)の実施結果と未検証範囲を記録する。段階全体の判定には[受け入れ条件](ACCEPTANCE.md)を適用する。

## 移行の進捗と残件（2026-11-13）

- 比較用2系統のNixビルドと現行製品のビルドを確認した。固定版にはCEF終了修正を明示パッチとして追加し、通常Web・ポップアップの正常終了と固定Web fixtureの修正前後の画像一致を確認した。
- 現行C++製品の合成fixtureは期待画素に一致して正常終了する。Web初期プロパティ通知、Scene→Web→Sceneの切替、欠落HTMLの切替拒否も検証済み。固定版の既知の画素差は記録し、画像・解像度・正常終了は必須としている。
- 実Steam壁紙は静的Scene・動的Scene・Video・Webの4素材で時系列比較を実施。文字の上下反転を修正し、静的Sceneはdotfiles基準と25フレームが一致した。動的Sceneと動画は3系統で継続した動きを確認。Webは現行だけが描画・動作し、初期プロパティ未対応の旧基準版は黒画面になるため一致比較はできない。再生位相・乱数は未制御で、入力・音声連動と実GPU／Waylandはこの比較に含まない。条件と結果は [fixtureの説明](../../tests/rewrite/README.md) に記録する。
- 2026-11-12取得のOpen Issue 254件を評価し、再現性で17件を採用、237件を除外した。2026-11-13に、KDEを必須環境に含めないユーザー判断により #370 を除外し、現在は採用16件・除外238件。元評価・採用理由と今回の除外理由は保存済み。#370 の除外は修正完了と数えない。評価・採用は修正完了やローカル再現済みを意味しない。Rust本体はP2基盤の実装に着手しており、製品の統合性能測定は未実施。
- #659 の台帳を現行コードに合わせた。mainloop は最大32回の非ブロッキング反復へ変更済みだが、fragsize は100ms、maxlength は合計7.6秒相当の設定が残る。現行の遅延・backlogは未検証で、P2の採用対象を維持する。
- dotfiles は b016d7d1 を固定し、P0 比較用の本体基準は a0ddce5。5パッチを現行コードへ統合し、既修正の vec2 padding、particle placeholder、画像サイズ保持を維持した。原パッチから修正した点はテキストの座標・回転方向、インデックスのアップロード先、全レイヤー非表示時の姿勢、最終スキンパスの色の二重適用。実 GPU の画素比較は残る。
- README の要件一覧を実装に合わせ、KissFFT、D-Bus、FreeType を記載した。ディストリビューション別の導入コマンドは引き続き検証が必要。
- ルート CMake の最低要件を同梱 glslang に合わせて3.22.1へ更新した。
- 2026-11-13 の限定試験で Rust の Xwayland/EGL 接続を確認し、共有 GL の準備側同期と CEF PCM 経由ゲインを選定し、往復シェーダー変換・共有メモリ転送の初期実装を維持した。資源予算・キュー・履歴と画素差・性能閾値は受け入れ条件に固定した。実測値と設計上の上限は区別して記載する。
- 残る実証は Rust 非同期準備中の旧壁紙、CEFの正式AV同期と統合時の二重出力防止、共有メモリ・GPUI・合成を含む転送、製品切替時間、実モニター切断と耐久試験。試作の成功を P2／P5 の完了扱いにしない。Vulkan は今回の必須要件に含めない。

## P0 — 完了判定（2026-11-13）

保存証拠の監査により、P0の完了条件を充足したと判定する。ローカル証拠 `.cache/rewrite/p0-closure-{current,upstream,dotfiles}/` の固定比較2系統と現行の各6 fixtureについて、保存BMP全18枚のハッシュが記録と一致し、既存の正常終了記録を確認した。採用16件・除外238件の分類、根拠と割当も整合している。

今回は再ビルド・再実行ではない。比較バイナリの記録上のNix storeパスは現存せず、次の検証で必要になった時点で固定packageから復元する。基準版の既知の画素差は残り、この判定はP2の製品互換性合格を意味しない。P1全体の完了判定は保留したまま、P2基盤の実装に着手する。

## P1 — C++ 依存整理と C ABI

**実装状況（2026-11-13）** — `RenderContext` のアプリ／出力ドライバー依存と描画用グローバル時刻を除去し、設定とフレーム値を分離した。CLI と C ABI は同じ `CScene` とアセット構築処理を使う。[シーン C ABI v1](../SCENE_ABI.md) に生成・更新・描画・リサイズ・プロパティ・停止・破棄・エラー取得とホストの GL 所有権を定義した。メディア通知は更新呼出中に同期処理し、非同期取得側のキューと世代選別はホストが担う。音声・購読・シェーダー等の寿命管理も整理した。C ABI の契約・描画・生成失敗後の再生成と音声再生／再接続の4テスト、CLI の4つの Scene fixture（27画素サンプル）が通過した。CLIはP2のScene分離前のバイナリ・共有ライブラリ・素材のハッシュを照合して再検証済み（ローカル証拠 `.cache/rewrite/p1-cli-current/summary.json`）。描画検証は Xvfb／llvmpipe、音声は SDL のファイル出力と隔離した PulseAudio を使用し、音声処理は ASan／UBSan でも検証した。

SceneScript の `Date` とタイマーは生成時からホストのフレーム時計を参照する。Wayland の経過時間も単調時計へ統一した。QuickJS オブジェクトの参照管理とプロパティビルダーの静的登録を修正した。拡充前には契約・描画・メディア・時計・寿命管理・sanitizer・音声の関連8テストがXvfb／llvmpipeで成功し、GPUのXwayland・ネイティブWaylandでも描画・メディア・寿命管理の各3テストが成功した。寿命管理試験は従来の5ケースに粒子・音声・音声取得後の生成失敗を加えた8ケースをwarmup後に各16回実行し、粒子の既知画素、SDLの実callbackによる非ゼロPCM、失敗直後の正常音声生成、SDLデバイスとFFmpeg入力のopen／close、SDL close後100msのcallback停止、購読・GLの解放を検査した。限定sanitizer計装も粒子・音声処理へ拡充した。

ローカル証拠 `.cache/rewrite/p1-lifecycle-completion/` では、Xvfb／llvmpipeの通常版・ASan／UBSan／LSan版が2/2、RTX 4070のXwayland・ネイティブWaylandの通常版が各1/1成功した。当初のWayland sanitizer実行では480 bytes／4 allocationsが残った。レビュー修正後は音声open失敗直後・巻戻し前のSDL device非ゼロ／既存FFmpeg入力1件を各版17回すべてで確認した。正常入力を除いた負対照は失敗し、通常版・sanitizer版2/2は成功、独立再レビューも完了した（`REVIEW-FOLLOWUP.md`、`review-green.log`）。PSS増加の内訳とドライバー内部のGPU資源も未検証であり、自前資源の解放成功をプロセス全体の回収証拠とはしない。

GLFW上流の6行の修正をbackportし、Waylandの192 bytes/windowを解消した。Nix評価でdefault／testsのみ修正版を使い、固定比較2系統は元版を維持することを確認した。既存lifecycle実行ファイルへの修正版差替えでは残留が480から288 bytes／2 allocationsへ減ったが、LSanは不合格のままである。今回の実lifecycleのleak-check直前には、生存するFontconfig設定が288 bytesを所有することをGDBで確認し、256＋32 bytesのアドレスが後続のLSan報告と一致した。相対offsetによる所有関係をLSanが追えないことを確認したが、外部資源を明示回収した証拠ではなく、LSan不合格は維持する。観測の限界・証拠・再現手順は[ローカル調査記録](../../.cache/rewrite/p1-wayland-lifetime/RESULTS.md)に保持する。

専用hotplugホストは人工イベント列の試験と実Wayland上のpreflightで、既知画素・GL資源解放・コンテキスト破棄を確認した（ローカル証拠 `.cache/rewrite/p1-hotplug-integration/` の `tests.log` と `preflight/run/`）。ホストの準備と独立レビューは完了したが、現在は実モニターの切断操作を実施できないため、切断・再接続は未実施のまま持ち越す。P1の実機条件は未完了であり、実機操作が可能になった時点で再開する。再開時は2出力以上を接続した状態で `tools/run-scene-hotplug-test.sh build/p0-runtime/output/scene-abi-hotplug --observe /tmp/lwe-hotplug-physical 300` を実行し、一部切断→最後の出力切断→再接続を順に行う。これは専用ホストの検証であり、製品の出力復旧や内部GPU資源の回収を証明しない。全種類のシーンも未検証で、P1全体の完了判定は保留する。未実施項目の理由・必要環境・再開条件を保持してP2基盤の実装へ進む。未実施を合格・完了に読み替えず、段階・製品の最終受け入れは全条件の充足で判定する。

独立レビューで、ABI のプロパティ入力検証、共通の16進色解析、アルバムアート解除後の描画候補保持を修正した。現在の ABI は GLEW の共有状態に合わせ、同時に生存するセッションを同じ GL コンテキストに限定する。P2 では C++ セッションを同じ描画コンテキストに限定したまま、独立した GL ローダーを使う準備用共有コンテキストと完成済みプログラムの受渡しを追加する。GLEW と準備側の関数・機能判定の干渉を防ぐ。現行 ABI の同一描画コンテキスト制約の撤廃は必須ではない。

## P2 — 基盤の実装（2026-11-13）

Scene ABIを `liblegacy-scene.so` へ分離し、旧CLIも同じライブラリを共有リンクする構成にした。CEF・旧アプリ・出力ドライバーの分離を実装し、Xvfb／llvmpipeでABI4試験とlinkage検査が5/5成功した。ELFでも禁止依存・旧アプリ等のシンボルがないことを確認した。旧CLIはfactory単独compileとソース分割・定義の検査までで、全体の最終link／実行、実GPU、新Nix全体buildはこの単位では未検証。SceneのMP4／動画TEXに必要な `GLPlayer`／`MemoryStreamProtocol` とlibmpv依存は暫定保持し、Rust mediaからの動画texture供給への移管を残す。完全なlibmpv分離は未達である（[ローカル実装記録](../../.cache/rewrite/p2-legacy-scene/RESULTS.md)、同ディレクトリの `tests.log`・ELFログ）。

Nixの通常CLI／tests配置probeでは、既存ABI契約テストとSceneライブラリのコピーをautoPatchelfで修復し、両配置で起動に成功した。これは実製品のNix build・最終store出力の検証ではない（ローカル証拠 `.cache/rewrite/p2-native-nix/RESULTS.md`）。

Rust app入力は旧argparseの短縮オプション連結互換まで実装し、22テスト・clippy・formatと独立レビューが完了した（`.cache/rewrite/p2-app-inputs/RESULTS.md`）。protocolはwire／framing等の基盤24テストに、`DetailsOmitted`の追加1テストを合わせて計25件を確認した。追加時のresults試験7件は既存6件の再実行を含むため重複加算しない。protocolのclippy／format成功はdaemon client変更前の基盤時点の結果である（`.cache/rewrite/protocol/RESULTS.md`、`20-details-green.log`）。

runtime操作台帳は再送・取消・有限履歴とlive完了通知の分離を実装し、レビュー修正を確認した。22テスト・clippy・formatが成功した（`.cache/rewrite/p2-runtime-ledger/validation.md`、`live-tests.log`）。daemonから入力変換・台帳を利用する境界は追加したが、この単位時点では実rendererは未接続であり、後述の制御統合による保存検証も製品の実再生・撮影の合格とはしない。

legacy-scene FFIは15テスト・clippyが成功し、CのABI layout／signature oracleとの照合とcallback異常のScene単位隔離を独立レビューで確認した。実GLでの成功Sceneの生成・描画経路はこの単位では未検証（[ローカルFFI記録](../../.cache/rewrite/p2-legacy-ffi/RESULTS.md)）。

platformはNiri／Xwayland・RTX 4070の実windowで128×80へのresize・描画・readback、共有programの赤20/20一致、初回準備中2フレーム・再準備中の旧赤4フレーム継続、16回のprepare／releaseを確認した。root workspaceのlocked test・clippy・formatと独立レビュー修正の確認も完了した。一出力に限定した検証で、cache・永続worker・Scene／GLEW接続・Wayland native・統合性能／耐久・実モニター切断は未検証（[ローカルplatform記録](../../.cache/rewrite/p2-platform-xwayland/RESULTS.md)）。

daemon／共通clientは実Unix socketと隔離子プロセスでdaemon 15/15・client 3/3、対象clippyが成功し、独立security再レビューも完了した。この単位では製品の実処理は未接続で、変更操作は受付前に明示拒否した。後続のプロパティ一覧接続は下記を参照。異UIDの実接続、再生処理のterminal配送、desktop終了時の回収は未検証（[ローカルdaemon記録](../../.cache/rewrite/p2-daemon/RESULTS.md)）。

settingsはatomic保存・世代管理・容量境界を実装し、最終24テストと追加の容量境界1件、計25件を確認した。対象clippy／formatと独立レビューも完了した。daemon／rendererへの接続と実電源断は未検証であり、保存API単体の成功を製品の設定追従・描画反映の合格とはしない（[ローカルsettings記録](../../.cache/rewrite/p2-settings/validation.md)）。

native CPU planのstage1はGLなしの解析・variant列挙を実装し、限定8テストと同期経路への74 stage source一致、独立レビューを確認した。後続のnative CPU変換・借用attachは下記stage2で追加し、Rust CPU cacheは後述の準備単位で実装し、GPU／runtime接続は残る。既存asset全量読込・TEX decode全体の容量保証は含まない（[ローカルplan記録](../../.cache/rewrite/p2-scene-plan/RESULTS.md)）。

Rustの実GL Scene診断は不要なclipboard連携を診断内で抑止した最終ログで、RTX 4070／Niri／Xwayland上の同期Scene生成・描画・resize・停止・破棄、生成失敗後の回復、共有glow workerとの併用、MPV経由resolver callbackを確認し、独立レビューも完了した。対象2crateの通常24テスト・clippy／formatも成功。これは同期比較経路の限定検証で、非同期attach／cache・製品性能・外部GPU資源回収の合格ではない。製品GLPlayerのclipboard抑止も未対応（[ローカル実GL記録](../../.cache/rewrite/p2-rust-scene-gl/RESULTS.md)）。

mediaは固定libmpvの非同期操作FIFO、容量制限付き準備pool・cancel、保持済み初回frameの検出、異常時回収を実装し、12 unit testsと実GL描画・停止、対象clippy／format、独立レビューを確認した。準備中の旧描画継続も限定実証したが、app／runtime・旧C++動画textureへの接続、実音声PCM・A/V同期・性能／耐久は未検証（[ローカルmedia記録](../../.cache/rewrite/p2-media-mpv/RESULTS.md)）。

Wayland platformは独立最終レビューを通過し、実niriの3出力に作成した自前surfaceで共有program・resize・readback／present・資源回収と新世代での再openを限定実証した。実GPU上の故障注入2件と、模擬compositorでの出力追加・削除も検証した。物理切断・実driver障害・runtime統合・性能／耐久は未検証であり、人工イベントや自前surfaceのcloseを実機hotplugの合格とはしない（[ローカルWayland記録](../../.cache/rewrite/p2-platform-wayland/RESULTS.md)、同ディレクトリの `live-final.log`・`live-failure-cleanup.log`）。

transitionは制御時刻・制御backendによる35試験、routingは出力／span所有・回収待ちの11試験が成功し、それぞれ独立レビューを確認した。実backend・router・保存との統合、実映像／音声の300ms同期・性能／耐久は未検証（[transition記録](../../.cache/rewrite/p2-transition/RESULT.md)、[routing記録](../../.cache/rewrite/p2-routing/RESULTS.md)）。

Rust appのNix packageは固定store source snapshotに対してx86_64でapp限定build・37試験・制御CLI smokeが成功した。両archの固定baselineは不変で、aarch64は評価のみ。並行更新中のcheckout全体やrenderer／mediaのbuildを検証したものではなく、daemonの正常終了時回収も未検証（[ローカルRust Nix記録](../../.cache/rewrite/p2-rust-nix/RESULTS.md)）。

native stage2はCPU変換・program-set検証・完成program借用attachを実装し、独立再レビューを通過した。限定11/11試験はattachのみ `LP_PERF=no_rast_linear` を設定したllvmpipe条件下の結果である。既定llvmpipeは旧同期経路も同じ誤画素を示し、未解消として残す。NVIDIA／Xwaylandでは同設定なしでuniformの赤64→32、二Scene分離・片方停止後の描画とScene shader経路のcompile／link／wait=0を確認した。このnative単位ではRust接続を検証しておらず、後述のbinding追加後も製品cache／scheduler・動画TEXの接続、広範囲画素比較・性能／耐久は未検証（[stage2記録](../../.cache/rewrite/p2-scene-attach/RESULTS.md)、[契約記録](../../.cache/rewrite/p2-scene-attach/CONTRACT.md)）。

Rust staged FFIはplan／convert／program-set／attachとprogram leaseの借用寿命を実装し、通常23試験・対象clippy／format、独立レビューを確認した。optional GPU診断は実NVIDIA／Xwaylandでplanの消費前後の失敗、二Scene分離・uniform更新・host program寿命、native compile／link／wait=0を確認した。診断のGPU準備は同一context上であり、共有worker・製品cache統合の証拠ではない（[staged FFI記録](../../.cache/rewrite/p2-staged-ffi/RESULTS.md)）。

Rust CPU準備はworker・有界scheduler・共有CPU cache・directory flock付きdisk cache・typed PlanHandoffを実装し、scene限定45試験とstaged限定7試験、対象clippy／format、親独立レビューの修正再確認が完了した。取消／世代失効・使用参照と予算の保持・回収を検証したが、予算は計上対象payloadに限りnative asset heap全体を保証しない。CPU準備と共有GPU workerの接続は後述のowned Sceneで限定検証済みだが、製品runtime接続は未合格（[CPU準備記録](../../.cache/rewrite/p2-cpu-preparation/RESULTS.md)）。

CPU cleanupは `Ticket::discard`／`PreparedScene::discard` の要求固有receiptを追加し、scheduler25件・preparation11件と親レビューを確認した。共有Budget総量ではなく当該要求の所有物回収で完了を判定する。backendのReleased通知への実接続は未検証（[cleanup receipt記録](../../.cache/rewrite/p2-scene-cleanup-receipt/RESULTS.md)）。

GPU program cacheは通常32試験・実Xwayland3試験・Xwayland／Waylandの実GL回帰9件と親独立レビューを確認した。同キー共有・lease・取消・LRU・世代失効を検証したが、この単位時点では無音owned Scene adapterまでの接続で、daemon製品接続とプロセス全体の予算配分は未完了だった。program容量はsource bytesによる推定で、driver内部容量の実測ではない（[GPU cache記録](../../.cache/rewrite/p2-gpu-cache/RESULTS.md)）。共通 `resources` のBudget／Reservationは6試験が成功し、sceneは再公開shimへ移した。この単位時点では同じBudgetの製品への実注入はnamespace統合で進行中だった。後続の単一出力Scene製品接続とScene範囲の予算注入は下記のとおり限定検証済みだが、runtime全体への注入は未完了で、native heap／PSS全体の上限保証ではない（[共有予算記録](../../.cache/rewrite/p2-resource-budget/RESULTS.md)）。

CLI lifecycleは現checkoutで限定16試験と対象clippyが成功し、対応する受付・完了・結果照会を検証した。この単位時点では通常Runは未接続で、実PropertyQueries worker処理中のCtrl+Cも未検証（[CLI記録](../../.cache/rewrite/p2-cli-client/RESULTS.md)）。

プロパティ一覧は通常CLI→daemonへ接続し、server-issued scopeの下でAccepted→CompletedとResult再照会を使う。app専用14件・worker5件・protocol28件と各対象Clippyが成功し、親最終レビューを完了した。隔離した同時2CLIがdaemon1個を共有し、設定file hash不変・outputs／sessions空・観測時GPU／audio device FDなしを確認した。project／common assetsはディレクトリまたは直接PKGを受け付け、探索順はproject directory→scene.pkg→gifscene.pkg→common assets→caller cwd。30秒は協調取消の開始期限であり、blocked filesystem syscallの強制中断はしない。色 `255, 0, 0` のalphaは旧C++の0に対してRustは1となる既知差を残す。この単位時点では通常Run・window・screenshotは未接続で、script／描画／音声や#733全経路の合格には含めない（[一覧接続記録](../../.cache/rewrite/p2-property-query/RESULTS.md)）。

Scene session audio gain APIはstaged attachの起動前gain 0、同期createの既定1、generation／owner threadと有限値検査、muteを実装した。実SDL disk callbackのPCMとRust限定4 checks、独立レビューで確認した。追加の初期化／device open失敗注入では、音声要求済みstaged attachの失敗・cleanupとdeviceなしsetterの拒否、直後の正常回復を検証した。同期create／旧CLIの無音フォールバックは維持する。この単位時点ではRustの300ms統合は未接続。後続Scene gain接続後も正式AV同期・実device・個別stream／scriptvolumeは未完了（[Scene音声記録](../../.cache/rewrite/p2-scene-audio-gain/RESULTS.md)）。

後続の音声cadence修正は公開ABI structを変えず、stagedの要求／取得specとSDL互換callbackを512framesにし、同期create／旧CLIは4096を維持した。専用DSOのnative試験1件が3.82秒で成功し、gain／mute、無音中を含むPCM消費、stop／destroy後のcallback停止、初期化・open失敗時の回収を確認した。48kHzの512frames＝10.67msはPCM長であり、実device latencyの保証ではない。gain反映試験はcallback gateとPCM在庫を制御しており、自由走行時刻の測定と区別する。実AV同期・製品フェード・負荷／耐久は未検証、個別volume／scriptvolumeも未実装。下記SceneBackendの約85ms callback観測とNix checkpointは旧DSO時点の記録であり、新DSOで再試験した結果ではない（[cadence記録](../../.cache/rewrite/p2-scene-audio-cadence/RESULTS.md)）。

managed Scene audioの追加ABIは既存optionsのサイズ・版を維持し、mainへの同期proxyによるopen paused→構築→start、close quiescence後の破棄をnative単位で検証した。専用DSOで新契約／lifecycleと既存gain／attachの限定4試験が成功した。旧音声有効SDL経路との併用は禁止し、close失敗等は解放済みとせずabortする。callbackには既存SDL_MixAudioFormatと消費済みbuffer解放が残り、固定版F32 mixerだけのSDL独占契約例外は一次根拠と依存レビューで確認済みだが、SDL全般の呼出許可ではない。この単位時点ではapp vtable adapter／main統合は未接続で、実AV・性能・製品フェードの合格には含めない（[managed audio記録](../../.cache/rewrite/p2-scene-managed-audio/RESULTS.md)、[ABI契約](../SCENE_ABI.md#ホスト管理の音声bridge)）。

managed Rust FFIは公開型／関数とowned attach wrapperまで実装し、限定17件・対象Clippy／formatが成功、親レビューを完了した。実native DSO＋fake vtableで寿命と失敗回収を確認したが、callback並行実行や実deviceは対象外。既存staged描画診断の赤値143（期待191）は変更前Rustでも同じDSOで再現し、原因未確定・未解決として保持する。media serviceとのapp vtable adapter／main接続の成功には数えない（[managed FFI記録](../../.cache/rewrite/p2-managed-audio-ffi/RESULTS.md)）。

後続のScene音声製品接続はdaemon mainのAudioRuntimeとcontrol worker、managed bridge／ReadyPlanを接続し、音声client未注入の全実行境界で音声有効要求を拒否する。OwnerLostとclosure終了を分け、実終了までpumpとsingleton lockを維持する。限定daemon19／playback6／property14／Scene純3／threaded13、scheduler25、nested niri Scene8件と対象Clippyが成功した。保存Playingのmetadata照会でもSDL init／attach／renderは0だった（[Scene音声接続記録](../../.cache/rewrite/p2-scene-audio-integration/RESULTS.md)）。

隔離nested niri＋private Pulseの実CLIでfull／half（RMS比約0.500071）、別のaudio-disabled Scene、Scene切替、次device open失敗とtone取得後native構築失敗時の旧画素・PCM・saved保持、Stop回収と同daemon再Selectを確認した。成功attach5件は全てmanaged、失敗2件、旧attach0件。SDL init／open／start／pause／closeはmainで実行し、400ms close注入中のStatusは約57.3msだった。`--silent`はdeviceを開かない別Scene選択で、稼働deviceへのmute検証ではない。一度の応答を性能合格とせず、正式AV・実speaker・hotplug・耐久は未検証。試験後のSIGTERMでは終了せずSIGKILLを要したため、この単位時点ではSIGTERM正常shutdownも未合格だった。過去の無音限定proofを置き換えず、製品全体の受け入れには数えない。

後続のdaemon SIGTERM／SIGINT対応はlistenerを先に閉じ、control／owner回収中もmain audio pumpとsingleton lockを維持し、OwnerLostを終了失敗へ伝える。最終binaryでquery-only TERM、音声中TERM／INT、Stop後TERM、close遅延中TERM再送の5条件がexit0となり、Scene／device回収・surface撤去・終了後再bindを確認した。専用fixtureでは終了エラー後も回収してexit1、handler／mask復元を確認した。過去のSIGKILL必要という履歴は保持する。この単位時点ではSettings／metadata／propertyの全worker joinは未実装だった。pending saveは既存の結果不明契約に従う。保存bytes不変は操作完了後の静止条件に限る。初回callback数0の失敗は根因未確定で、start後2秒待機を加えた最終成功と区別する。実daemon起動遅延中signal・GPU個別削除・正式AV／耐久等は未検証（[signal記録](../../.cache/rewrite/p2-daemon-signals/RESULTS.md)、[native5条件](../../.cache/rewrite/p2-daemon-signals/native/RESULTS.md)）。

後続のSettings worker lifetime修正は停止要求→描画shutdown→worker joinを接続し、Dropでも開始済みI/Oの自然完了までsingletonを保持する。専用worker3件、実flockを使うServer明示終了／Dropと再起動後BootChanged、daemon19／signals2／playback6／threaded13件、対象Clippy／formatが成功した。metadata／property全workerのjoinではなく、保存取消・結果復元・終了時間上限を保証しない。関連control回帰はext4で45成功・3失敗・5ignoredの未合格を保持する。変更前対照でも2件再現しwatchは単独成功、tmpfsでは48成功・5ignoredだったが、別条件での成功はext4合格を代替しない。失敗時I/Oは未捕捉で原因未確定。後続fixture改善は次段落のとおり（[Settings終了記録](../../.cache/rewrite/p2-settings-worker-shutdown/RESULTS.md)）。

後続の制御fixture同期化はmanual clockとrequest frontierの進行待ちで操作競合試験の実時間依存を除き、共有checkoutのext4でcontrol48成功・5ignored、daemon19／signals2／playback6、設定worker3件と対象Clippy／formatが成功した。本番Clock・watch100ms・fade300msと操作結果のassertionは維持し、性能閾値を緩めた合格ではない。frontierはdirectory fsync完了の証明ではなく、進行停止・最終結果の3秒guardも残る。前単位のext4失敗は履歴として保持し、この通常実行では故障注入を要する5件はignoredのまま（[fixture同期化記録](../../.cache/rewrite/p2-control-fixture-synchronization/RESULTS.md)）。

後続の保存障害注入はSettings lifetime／時計同期変更後の同一binaryで、通常実行のignored5件をexact指定で各1件実行し、すべて成功した。directory fsyncのEIOとreadback妨害に対し、durability unknownの通知、Prepare抑止、readback回復、自己保存と外部更新の区別を確認した。harnessは対象名・1 passed／0 failed・exit0を検査する。過去のignored記録は維持し、実電源断・storage故障・kernel writeback・クラッシュ耐久の合格には数えない。製品source変更なし（[保存障害注入記録](../../.cache/rewrite/p2-durability-faults/RESULTS.md)）。

owned Scene adapterはnative CPU準備→共有GPU worker→CPU program-set検証→owned attachを無音で接続し、40描画とswap（初回6、レビュー修正後3）、native compile／link／wait=0を確認した。swapはcompositor表示完了の計測ではない。取消・世代失効と全batch公開前のrollbackでFBO 10生成／10削除を確認し、親レビュー3指摘を修正した。metadata／programの共通予算接続は下記の追補で検証済みだが、この単位時点ではdaemon製品backend・全体予算注入・音声は未接続（[owned Scene記録](../../.cache/rewrite/p2-owned-scene/RESULTS.md)）。

後続の固定catalog・単一出力SceneBackendは実socket→fade→保存・失敗回復・stopまで接続した。新backend4件、既存owned Scene回帰、対象Clippyが成功し、GLerrorのScene別帰属・同tick壁時計・destroy後のGLerror残留を修正して親再レビューを完了した。実niri小surfaceで端点／中間画素差0、SDL disk callbackで同tick gain反映を確認した。従来の無音adapter単体より進んだ限定実証だが、この単位時点では通常CLI Runや任意入力には未接続（[SceneBackend記録](../../.cache/rewrite/p2-scene-backend/RESULTS.md)）。

フェード測定はpresent成功フレームの描画前tickによる赤端点→青端点の時刻差であり、swap時刻差や実display timingではない。322.21／324.65msの上限超過を含み、300msの受け入れは未達。音声回のowner tick最大164.37ms、返信を受信できたStatus往復最大175.06msを観測したが正式標本条件を満たさず、未返信probeも集計外。実device・AV同期・制御応答／性能は未合格で、制御通信の分離は後続の限定transport検証まで進んだ。

ThreadedBackendは最大2slotと予約Stop枠、両セッションのatomic batch、16イベント＋未送信1件のtransportを実装した。native操作・破棄を同じ描画所有threadに置き、shutdown receiptは所有closure全体の終了を待つ。fatal owner／poisoned EGLでは新規保存の派生を抑止してServerを終端し、次bootで旧Pendingを結果不明とする。喪失前に送信済み／競合した保存の取消保証ではない。親レビュー修正後の直列実行はcontrol46件・daemon15件・threaded12件（子process入口1件を含む）、対象Clippy／formatが成功。別実行のniri 64×64 Scene owner試験1件も成功し、closure終了後の追跡CPU／GPU予算は0だった。旧DSO・音声無効の限定試験であり、通常Run・物理hotplug・正式AV／性能は未完了（[threaded記録](../../.cache/rewrite/p2-threaded-backend/RESULTS.md)）。

同単位の並列controlは44成功・2失敗で、直列成功を並列安定性の証拠にはしない。既存Sceneソケット試験も4件中3成功・1失敗、失敗ケースは単独再実行でも失敗した。中間mixのpresent=falseはframe gate待ちとframe failureを区別できず、原因未確定。present成功間隔約0.87秒／1.00秒は診断上の観測値であり、実機環境の阻害と断定しない。これらの不合格は保持する。

この単位時点では通常CLI Runは明示単一screen-root・silent・30fps等の対応optionに限定してSceneへ接続した。非対応optionは受付前拒否し、metadata-only queryでは描画ownerを起動しない。初回Prepareでownerを遅延生成し、最新の観測済み予算を注入してScene準備／描画で共有する。Resume、初期化失敗後の再試行、初回空frame／opacity0のpresent抑止、最後のStop後のsurface撤去を実装した。最終ソース＋新managed-audio DSOで直列119件（ignored11件）と実niri小surface試験2件、対象Clippy／formatが成功した。この試験では新DSOでも旧attach・無音経路を使用した。通常CLI→daemonのLoadFailed→Stop・停止保存も確認し、親最終レビューを完了した。この単位時点では通常CLIの実表示・保存成功・CLI離脱後の継続の通し受け入れは未合格だった。既存socketの `no presented transition frames` は同単位の最終変更後未再実行で、後続の隔離検証と実desktop未解消は次段落のとおり。並列setupの1失敗も後の直列成功と分けて保持する。開始済みownerへの予算動的更新・disk cache注入は未接続で、共有予算はScene範囲に限る（[CLI Scene記録](../../.cache/rewrite/p2-cli-scene/RESULTS.md)）。

後続の隔離nested niriではScene関連8件と通常CLIの無音・30fps・単一出力の通し検証が成功した。Select／保存、赤→青、CLI退出後の描画継続、破損素材時の旧画素／saved保持、Stop後surface撤去・描画停止、同boot再Selectを確認した。製品コード・既存assertionは変更していない。実desktopではframe callback待ち854.049／993.384msが中間mixのpresentを妨げた直接証拠を得たが、具体的な遮蔽／scanout条件は未確定で失敗は未解消。隔離試験の325.152msも描画前時刻差で300ms±16.67msを超え、正式AV／性能は未合格。外側timeout後のcleanup注入は起動済みquery-only専用daemonの回収・冪等性まで成功し、起動競合・強制終了時の正常shutdownは未検証（[present切り分け・隔離CLI記録](../../.cache/rewrite/p2-scene-present/RESULTS.md)）。

GPU共通budgetはowned adapterのartifact／reflection保持容量を共通CPU台帳へ予約し、失効lease／snapshotの最終Dropまで保持する。programはpendingからliveへ同じ共有GPU予約を移し、Wayland全close／再生成でも注入台帳とローカルCacheLimitsを維持する。実GPU5件・loss注入2件・世代競合2件・40描画／3swap、ローカル上限2件とloss回帰1件を確認し、親再レビューが完了した。旧cache記録のconstructor／予算接続説明はこの追補で更新する。driver量・製品全GPU heap・native asset heapの保証ではなく、daemon全体の予算注入は未完了（[GPU予算記録](../../.cache/rewrite/p2-gpu-budget/RESULTS.md)）。

daemon制御統合は遅延test backend・実SettingsStore・Unix socketで容量admission、保存durabilityと機械可読effect、初期state／read失敗・回復、publication失敗時の `ResyncRequired` を検証した。統合25件＋daemon15件＋protocol限定1件の後、追加・影響範囲9件が成功したが、再実行を含むため合算しない。単画面adapterはAssignmentを480KiBまでとする明示admissionを行い、wireの1MiB上限は変更していない。過大な既存settingsはStatus／Resyncで容量errorを返し、daemonは継続する。対象clippyと独立レビューを確認したが、この単位時点ではwatch／follow／Retry・実backend／router接続は残る（[制御統合記録](../../.cache/rewrite/p2-control-integration/RESULTS.md)）。

CEF専用hostの旧supervisor方式ではSIGKILL後に子孫3件が残り、試験側で回収した（[旧記録](../../.cache/rewrite/p2-web-host/RESULTS.md)）。最新方式はdirect clone3のPIDFDとUSER／PID／MOUNT namespaceでinitを直接所有し、旧outer方式を置き換えた。実CEF9件・wrapper12件＋mixed procfs拒否1件・起動6段階の親死亡を検証し、security指摘とSession Drop順序修正の親レビューが完了した。保持Frameの画像予約は返却まで残ることも確認した。全命令間raceの保証や完全なsecurity sandboxではなく、この単位時点では音声sink・GPU・host pathの製品接続は未完了だった。後続の限定製品接続は下記のとおりで、runtime全体への同一Budget注入・耐久は引き続き未完了（[namespace統合記録](../../.cache/rewrite/p2-cef-namespace-integration/RESULTS.md)）。

CEF PCMは48kHz・stereo・480frame（10ms）×16slotの有界転送を実装し、v2 handshakeでPCM FDを渡す。CEF初期化前から通常音声出力を抑止し、最終CAS版では実CEFの画像3保持／resize／返却／stopとPCM保持／stop／Dropが各1件成功、隔離録音6.132秒の非zeroは0だった。最終Web unit26件と対象Clippyも成功した。120packet・overflow・suspend／resumeの試験はv1時点の証拠であり、v2最終版の再実行には含めない（[PCM転送記録](../../.cache/rewrite/p2-cef-pcm-transport/RESULTS.md)）。

画像・PCMは共有領域から親所有snapshotへコピーし、追加予算を最終Dropまで保持する。異常な子の上書きに対する不変性と、slot返却時の所有権違反の検出・予算回収を検証した。画像256MiB上限は維持し、1080p共有slot18枚とsnapshot18枚の同時保持は約284.8MiBとなるため拒否する。コピー後の性能、CEFの正式300ms AVフェード、耐久は未完了であり、隔離録音の無音を製品全体の二重出力防止の合格にはしない。

CEF→SDL音声出力の限定proofではprivate PulseAudio sinkへ実CEF音声を出し、最終録音でhalf／full 440／439Hz、RMS比0.5000876、開始前・gain0・mute・stop後の評価窓は全て0、追跡予算の回収を確認した。この旧Web専用owner方式はSDL3の非atomic refcountとSDL2互換device表の共有競合P1により承認を保留した。後続main serviceの結果とは別runの履歴であり、製品OS音声sink接続・実AV／フェードの完了には数えない（[音声出力proof・P1記録](../../.cache/rewrite/p2-cef-audio-output/RESULTS.md)）。

後続main SDL serviceはunsafeな唯一main ownerとclient要求方式へ変更し、旧Web専用SDL競合P1を単独API範囲で解消した。callback lock内はdetachだけ、資源回収はlock外とし、service6件・Web10件・公開API1件、専用dummy／driver失敗／実CEF試験が成功して親再レビューを完了した。新録音のRMS比は0.500107363、無音4窓は0、22,714 native操作はmainで実行し、終了時device／要求枠／CPU予約は0。underflow1088framesを観測しており、性能・連続性は未合格。固定版F32純mixerのみの例外は依存レビュー済み。この単位時点ではgeneric paused APIも未実装だった。後続のgeneric APIは下記のとおりで、この単位時点ではapp vtable adapter・製品main接続が未完了で、Scene／Webの同時本番接続は当時未承認だった（[main service記録](../../.cache/rewrite/p2-cef-audio-output/main-service/RESULTS.md)）。

generic paused deviceはopen-paused／start／消費型closeを追加し、callbackを最大512framesへ分割する。service12件・Web10件・取得spec7ケース、dummy混在・未回収Dropのabort試験が成功した。無音genericと実CEF Webのprivate Pulse混在録音は最大2 logical device、RMS比0.4998945181、無音4窓0、終了device／要求枠／CPU予約0を確認した。underflow224framesは性能合格に数えず、generic有声音の加算は未検証。親レビュー・録音再集計を完了したが、この単位時点ではapp／Scene実接続は未完了。後続接続後も正式AV／性能は未合格（[paused device記録](../../.cache/rewrite/p2-audio-paused-device/RESULTS.md)）。

Web playback workerはCEF起動・画像取得・描画と独立したPCM排出・単入力sink・停止回収まで実装し、worker12件・公開9件とSession／reaper／PCMの関連試験、対象Clippy／formatが成功した。最終固定ソースの実CEF＋private Pulseでは通常・main pump停止・driver失敗の3条件が成功。保持Frame返却後の完了、別Session保持中の個別回収、画像未取得中のPCM排出、stream世代再接続、failureと回収完了の区別を確認した。通常録音のhalf／full比は0.4998740636、評価した無音窓は0、終了時FD4→4・CPU／profile／device／要求枠0。瞬時flushや性能の保証ではなく、この単位時点では製品app接続・GL uploadも未完了だった。正式AV／性能・耐久は引き続き未完了（[worker記録](../../.cache/rewrite/p2-web-playback/RESULTS.md)、[最終3条件](../../.cache/rewrite/p2-web-playback/live/verified/RESULTS.md)）。

Web host固定パスはビルド時 `LWE_WEB_HOST` として同archのNix packageから渡す配線を評価した段階。この配線単位ではRust側消費と実app closure／起動ELFの確認は未完了だった。後続の埋込・起動確認は下記のとおりだが、Nix app closure buildは未検証で、旧app checkpointの成功を転用しない（[Nix配線記録](../../.cache/rewrite/p2-web-path-nix/RESULTS.md)）。

後続Web製品接続は単一出力・30fps・既存option制約の下でapp／GL upload・Scene共通CPU／GPU台帳へ接続した。通常CLIの同一bootでScene→指定entry Web→音声Web→Scene→Stop→Web再Select→Stopが成功し、失敗時の旧表示／saved維持、静的Web／Stopの無音、SDL open5／close5のmain実行とCEF子孫消滅を確認した。固定LWE_WEB_HOSTのbinary埋込と子孫exe一致も確認済みだが、Nix app closure buildは未検証。Web propertyは未接続（[Web製品記録](../../.cache/rewrite/p2-web-product/RESULTS.md)）。

停止後FD37は短期のWeb再選択2回で番号・link targetとも増加なし。初期6からの増分31は描画基盤と整合する分類までで、各所有者・必要性は未証明のため漏れゼロとはしない。GPU alpha試験の成分許容差1も正式画素差0の合格ではない。この単位の録音は定常窓のみで、後続の全区間観測は下記のとおり。正式AV／性能・耐久は未合格（[CLI最終記録](../../.cache/rewrite/p2-web-product/live/final/RESULTS.md)、[FD調査](../../.cache/rewrite/p2-web-product/live/fd-check/RESULTS.md)、[GPU限定試験](../../.cache/rewrite/p2-web-product/gpu/RESULTS.md)）。

後続Web AV単位は既定30fpsを維持して60fpsを接続し、この単位時点ではSceneと音声stream観測済みWebのReadyに初回非空callback完了を加えた。WebではPCM未消費のcallbackでも成立する条件だった。opt-in提示計測の時刻はnestedの `wp_presentation` feedbackから得ており、EGL swap完了時刻・物理画面提示時刻とは区別する。全区間録音を伴う観測では、nested中心1画素のexact端点3回が約316.598／311.021／311.010msで固定範囲内だった。ただし全画素・物理提示・性能の合格ではない。Scene→Webの同一音声窓で定常振幅比の和の不足を約0.265／0.261観測し、捕捉先頭の欠落量・絶対時刻は未確定、正式AV全体は未合格。Cancel／Stop／host異常／SDL失敗後の回復も限定確認した。旧invalid録音は時間証拠に使わず保持し、新たな音声必須policyは採用していない（[Web AV記録](../../.cache/rewrite/p2-web-av/RESULTS.md)、[全区間観測](../../.cache/rewrite/p2-web-av/live/RESULTS.md)）。

後続Web音声単位では初期ゲイン公開→検証済みPCM投入→SDL handler登録の順に変更した。観測済みstreamのReadyは1 frame以上のPCMを消費したcallbackの完了で成立し、無音PCMやミュート時も含む。NoStreamを維持し、固定待機や音声必須policyは追加していない。対象Rust試験28件が成功した。opt-in traceではCEF→Rustの先頭16 packetのmetadataとFNV-1a非暗号checksumが一致し、先頭4 packetはCEF時点で全ゼロだった（[Web音声の検証記録](../../.cache/rewrite/p2-web-audio-causal/RESULTS.md)、[sink修正と試験](../../.cache/rewrite/p2-web-audio-causal/sink/RESULTS.md)）。

音源生成後の描画マーカー取得から捕捉パラメータ通知までは56.124msで、生成から通知までの下限にあたる。専用Pulseでの単独Web起動ではobserverを外してもcallback完了数1の状態を約1,255.787ms観測し、ring満杯で111 packetを破棄した。SDL／Pulse境界の原因、捕捉前に失われた正確なsample数、物理出力時刻は未確定。別ビルドでの原因切り分けであり、先行AV測定の判定と製品受け入れは未合格のまま（[観測結果](../../.cache/rewrite/p2-web-audio-causal/RESULTS.md)）。

追加のSDL／Pulse境界試験では、CEFなしの専用null sinkで最初の2回のcallback間に1.672秒の空白を観測した。初回writeは約6µsで成功し、次のPulse要求まで約1.670秒あった。null sinkの `norewinds=1` と、モニターの最初のPCMフレームを待つ条件でそれぞれ空白が短縮した。各条件は1回の試行で、Pulseサーバー内部の根本原因は未確定（[境界試験](../../.cache/rewrite/p2-web-audio-causal/boundary/RESULTS.md)）。

元runと再試験は各1試行。同じWebバイナリ・host・fixtureで、試験側のモニター準備待ちだけを変えた再試験では、先行の初回callback間隔1.245秒・ring満杯による109パケット破棄に対し、全callbackの最大間隔は10.812ms、同破棄は0件だった。underflowは704フレーム、最終適用ゲインは1で、専用プロセス・デバイス・予算の回収を確認した。workerのGraceful／終了コード0とは別に、最終PCM状態の `close_errors=1` はCEFへの終了要求後、捕捉中に届いたソケット切断通知だった。旧3試行も各1件で、全4試行で通知後に捕捉停止を確認した。今回の最終稼働statusから通知まで約2.721秒かかった理由は未確定。製品のSDL設定・Ready・ring容量は従来どおりで、通常の音声デバイスでの連続性と製品AVの受け入れは未確認（[再試験の集計](../../.cache/rewrite/p2-web-audio-causal/boundary/run.web-ready.13TEBl/analysis.json)、[終了通知の照合](../../.cache/rewrite/p2-web-audio-causal/boundary/RESULTS.md)）。

独立 `web-host` Nix packageはPCM v2導入前のfiltered source snapshotでx86_64 build、protocol5件と実CEF3件が成功し、観測したinit／worker／CEF子孫の実ELFがstore成果物と一致した。親レビュー済みだが、aarch64は評価のみ、未trackedファイルを含む通常Git flake入口は未検証。後続v2の結果は次段落を参照。この単位時点では製品host path解決・GPUは未接続で、耐久も未検証（[Web host Nix記録](../../.cache/rewrite/p2-web-host-nix/RESULTS.md)）。

PCM v2の固定snapshotもx86_64のweb-host単体Nix buildとstore ELFでのprotocol13件、実CEF画像保持／resize／stop 1件・PCM保持／stop／Drop 1件が成功し、親レビューを完了した。隔離録音2.115秒は非zero0。Rust probeは既存最終版バイナリの固定コピーで、Rust再buildではない。aarch64は評価のみ、この単位では実音声sink・fade・製品host path統合・性能／耐久は未検証（[v2 Nix追補](../../.cache/rewrite/p2-web-host-nix/v2/RESULTS.md)）。

ownedVideoの描画thread上のMPV内部compile／linkは10／5・2／1と観測され、compileゼロは未達。別のsoftware経路は境界・GPU画素試験を確認したが、他負荷を隔離した正式測定は未実施で、製品採用は保留。固定入力のdirect／PBO比較54組と端点12件は差0だったが、過去liveの1LSB差の原因は未確定。先行の3入力＋preview予備測定はtotal p95=13.956ms、transfer p95／p99=9.851／12.321ms、fade=322.222msで規定超過し、FD／PSSの基準値復帰も未証明。正式測定・採用は保留し、閾値を維持する（[SW proof記録](../../.cache/rewrite/p2-mpv-sw-proof/RESULTS.md)、[preview測定](../../.cache/rewrite/p2-mpv-sw-proof/pbo-preview-study/RESULTS.md)、[固定入力比較](../../.cache/rewrite/p2-mpv-sw-proof/precision-study/RESULTS.md)）。

SW ringの追加予備試験は全10条件でpublication p95が基準未達となり、採用不可のまま。固定pair 0のpreview36件は差0だが、模擬readerは先頭1byteのみを読み、native frame drop・実IPC・present・FD／PSS復帰は未確認。親performance再レビューは測定の妥当性の確認であり、性能合格ではない。正式な静穏枠測定を残す（[ring記録](../../.cache/rewrite/p2-mpv-sw-proof/ring-study/RESULTS.md)）。

Videoの後続cache内proofは固定libmpv 0.41.0のshader missを既存共有準備contextへ委譲し、paused静止動画の初回／resizeでstockと全画素一致する候補を得た。描画threadのcompile／link／両status問合せは0／0／0／0、workerは16／8／16／8だった。ただし不一致Readyを再試行しており、全Readyの正当性は未証明。AV・300ms切替・固定総予算・失敗回収は未検証で、worker失敗時にprogram回収が残る場合もある。製品採用は保留し、旧libmpv描画thread compileやSW方式の失敗を合格へ変更しない（[非同期Video方式proof](../../.cache/rewrite/p2-video-async-proof/RESULTS.md)）。

後続Video v3は、v2の15byte・差1の不一致を同期direct対照でも再現した後、stockと同じ中間出力経路を維持し、paused初回／resize各8Completeで全画素一致した。Completeは画素一致を判定条件にせず、不一致は再試行で隠さない。描画compile／link／両statusの4入口は0、CPU17件成功。最終cleanup補強版で初回／resize・実GLキー置換回収を再確認した。実compile失敗／cancelの2条件は補強前の保存版の証拠で、最終版の再実測ではない。v1の一候補一致とv2失敗は保持する。v3試作時点では再生中frame・AV／300ms・共有予算／ProgramLease・製品回収は未接続／未検証で、実ContextLostも未誘発（[Video v2／v3記録](../../.cache/rewrite/p2-video-async-proof/V2_RESULTS.md)）。

後続の製品向けVideoアダプターには、共有プログラムの借用lease、共通CPU／GPU予算、非同期の要求処理と再生時計、停止後の回収を接続した。CPUはApp 4件・platform 12件・native 5件とmedia関連の限定試験が成功。隔離nested niriの無音単一出力では、固定色の2世代で再生開始後2秒間にComplete画像を39／37回提出し、resizeと予算・lease・ストリーム回収を確認した。実desktop複数出力試験は不合格。この固定色試験が測ったのはComplete画像の提出回数。異なるフレームの進行は次の連番試験で確認した。AV／300ms切替、性能、ドライバー内部を含む総容量、SceneBackend／projectへの製品配線は未完了（[再開後の検証](../../.cache/rewrite/p2-video-integration/RESUME.md)、[証拠索引](../../.cache/rewrite/p2-video-integration/REVIEW-EVIDENCE.md)、[接続契約](../../.cache/rewrite/p2-video-integration/BACKEND.md)）。

無音・単一出力の連番Video試験では、リサイズ後にPTS差が診断条件の150msを超えた旧試行を保存した。同じ試験バイナリとfixtureでlibmpvを期限処理の修正版へ差し替えると、2世代の再生開始後2秒間で新規フレーム番号が37／36件進み、swap成功時点の最大PTS差は44／43msだった。resize前後の進行と停止後の回収も確認した。150msは事前に定めた診断条件。実desktop複数出力は不合格のままで、製品配線・AV／300ms切替・性能の受け入れは未完了（[連番Videoの検証記録](../../.cache/rewrite/p2-video-integration/numbered/RESULTS.md)）。

Rust Nixのnative依存追補は固定snapshotで通常package checkが未実装API参照により失敗した。同じsnapshotの検証用 `doCheck=false` 成果物ではELF／RUNPATH／closure・loader・制御smokeを確認したが、通常package合格の代用にはしない（[Nix追補記録](../../.cache/rewrite/p2-rust-nix/native-followup/RESULTS.md)）。

Scene DSOのNix packageは固定snapshotのx86_64単体build、配置header／DSOのC契約・gain拒否smoke、ELF／RUNPATH／closure確認が成功した。後続の固定checkpointではfixture7ファイルを明示的にsource filterへ追加し、doCheckを保持したx86_64のapp限定build／通常checkが129成功・0失敗・12ignored（成功にはcompile-fail doctest4件を含む）。実ELFのScene依存・RUNPATH／closureと、LD_LIBRARY_PATH／LD_PRELOADを解除したhelp起動も確認し、親レビューを完了した。aarch64は評価のみ。途中のthreaded実装を含む固定checkpointの結果であり、現liveや後続native変更、実GPU／音声動作、通常Git flakeの合格を示さない（[Scene Nix記録](../../.cache/rewrite/p2-scene-nix/RESULTS.md)、[app checkpoint](../../.cache/rewrite/p2-scene-nix/app-checkpoint/RESULTS.md)）。

follow／RetryはV2 `saved_requests` と同一flock／rename下のreceiptでローカル保存と外部更新を区別した。66件それぞれの成功を複数回に分けて確認したが、当時のgroupは35成功・11timeoutで、その不合格記録を保持する。fsyncが3秒超となる一例を確認したものの、全timeoutの原因は確定していない（[follow／Retry記録](../../.cache/rewrite/p2-follow-retry/RESULTS.md)）。後続のplayback Box化追補では限定136試験とstrict Clippyが成功し、その内訳のcontrol46件＋daemon15件は今回group実行で通過した。別pipeline harnessは初回timeout後、同じ閾値の単独再実行で成功したが原因未確定であり、全経路の安定合格とはしない（[playback追補](../../.cache/rewrite/p2-playback-contract/RESULTS.md)）。Scene backendと通常CLIの無音単一出力は隔離nested niriで通し成功したが、必須環境全体の受け入れは未合格。CEF namespaceとScene gainの限定検証は上記のとおり。GPU共通budgetのowned adapter局所接続は検証済みだが、daemon全体予算注入・Video音声接続と正式なplayback受け入れは未完了であり、製品合格に含めない。製品統合も継続中。実施できない検証は理由・必要環境・再開条件を記録して後続実装へ進むが、未検証を受け入れ合格にはしない。P1の実モニター検証等の未完了条件を持ち越し、P2全体の受け入れ完了とは扱わない。

## P3 — 入力基盤（2026-11-13）

[Wallpaper Engine との互換性調査](COMPATIBILITY.md)に、公開仕様と現行コードの照合で見つけた差と追加検証の候補を記す。

この節の既存 C++ 比較値は、Linux 版の既存挙動との差の検出に使う。MDL 入力14件、パペット頂点評価30件（後続の逆再生・加算・非表示の対照を含め34件）、Scene フレーム評価29件の比較はこの範囲に入る。Linux の合成 fixture は画像サイズやエフェクトと変形の組み合わせを限定検証している。親付き Text は10点中5点の一致で、出力方向の差は原因候補。Wallpaper Engine 本体との画素互換は未検証。今後は対象ビルドの本体解析から期待値を導き、手計算 fixture と実素材で Rust を照合する（[MDL fixture の由来](../../crates/scene/tests/fixtures/input_mdl/README.md)、[パペット評価記録](../../.cache/rewrite/p3-puppet-evaluation/RESULTS.md)、[5パッチの記録](../../.cache/rewrite/p3-patch-pixels/HANDOFF.md)）。

PKG入力は限定20試験、project／property入力は17試験が成功し、親レビューを確認した。現C++ oracleとの一致は自作fixture・対象metadata／propertyの範囲に限る。後続のCLIプロパティ一覧には接続済みだが、#733のscriptproperties→script全経路、Scene AST・再生経路接続・旧C++削除は未完了（[PKG記録](../../.cache/rewrite/p3-package-input/RESULTS.md)、[project／property記録](../../.cache/rewrite/p3-project-input/RESULTS.md)）。

TEX入力は限定20試験と現C++ oracleの12素材比較、親レビュー2指摘の修正再確認を完了した。コンテナ・mipmap・LZ4展開・animation metadataの範囲であり、この単位時点ではoptional tex-jsonも未対応だった。後続sidecar候補計算を除き、codec decode／adapter・製品接続・旧C++削除は未完了（[TEX記録](../../.cache/rewrite/p3-tex-input/RESULTS.md)）。

MDL入力は親レビュー修正後の限定16試験と対象Clippy／rustfmtが成功した。C++ oracle 14件（既知versionの12組、変換階層、既存card）の公開mesh／bone／clip fieldsを整数は厳密、floatは許容差 `1e-5 * (1 + abs(expected))` で比較した。flags・name／metadata範囲はC++比較の対象外で、Raw保持・root nameの絶対範囲は別fixtureで確認した。任意rigの意味エラーは診断付きmesh-onlyとし、bounds・取消・予算等のエラーは伝播する。MDLV0017/0019と#626／#669、Scene AST・評価・adapter・旧native削除は未完了で、P3全体の合格とはしない（[MDL記録](../../.cache/rewrite/p3-mdl-input/RESULTS.md)、[既知形式](../formats/rendering/MDL_FILES.md)）。

model入力はRaw JSON→型付きmetadataに限定し、material／puppetは文字列として保持してmaterial／MDLを開かない。親レビュー修正後の10試験・C++ metadata oracle 24ケースと対象Clippy／formatが成功した。有限hexfloatを含む文字列成分の完全読取と数値範囲を検証し、危険なC++ castや部分変換は再現せず拒否する。bare JSON `-0`はRustでは負のfloatゼロ、C++では正の整数ゼロとなる既知差がある。Scene AST・native adapter・製品接続・旧parser削除は未完了（[model入力記録](../../.cache/rewrite/p3-model-input/RESULTS.md)）。

Scene settings入力はRawSceneSettings→Camera／General／UserSettingに限定し、値・参照名／条件・script／scriptpropertiesを保持する。親レビュー修正後の13試験、C++ oracle一致30ケース、対象Clippy／formatが成功した。#733の日付書式はStringとして保持し、完全な数値の2〜4成分列だけをVecへ変換する入力修正を実装した。`NaN date`／`date NaN`等の混在列も順序によらずStringとなる。これら旧C++との意図的な差は一致ケースと別記している。実Project binding・JS／評価／描画、AST objects・native adapter・製品接続・旧parser削除は未完了で、#733全経路の完了には数えない（[Scene settings記録](../../.cache/rewrite/p3-scene-settings/RESULTS.md)）。

Object／Sound入力はbounded JSON上の共通Object metadata・kind判定の優先順・未評価UserSettingとSound payloadまで実装した。親レビュー後のObject8件＋既存Scene settings13件、実C++ oracle一致35ケース、対象Clippy／formatが成功し、既知差7ケースは一致対象と分けて保持する。UserSetting変換を共有するが、この単位時点ではvisual派生はkind判定のみで、後続Text／Image／Particle入力を除き、Light／Shapeは分類・共通metadataのみ。Scene AST・階層／評価・native adapter・製品接続やIssueの完了には数えない（[Object／Sound記録](../../.cache/rewrite/p3-object-input/RESULTS.md)）。

Text入力はRawObjectでTextが選択された場合だけTextPayloadを検証し、未評価のsetting・color・size・padding・alignmentと共通scale／visibleを保持する。Text6件を含む回帰58試験、実C++ oracle一致37ケース、対象Clippy／formatが成功し、親レビューを完了した。既知差10ケースは一致集合と分離し、Rust期待を検証する。font解決・レイアウト／描画・JS評価・property binding・Scene全AST・native adapter・製品接続は対象外で、#733の完了には数えない（[Text入力記録](../../.cache/rewrite/p3-text-input/RESULTS.md)）。

Image入力は未評価ImagePayloadまで実装し、Image8件を含む回帰45試験・C++ oracle一致24ケース・対象Clippy／formatが成功した。sizeはUserSettingを保持し、初期size投影はbinding後の値ではない。model／effectは未解決参照、instance textureは解決後の先頭material passへの条件付き追加候補で、適用済みではない。oracleのmodel／effect loadはstubであり、実asset解決・評価・Scene全AST・native adapter・描画・製品接続やIssue完了を示さない（[Image入力記録](../../.cache/rewrite/p3-image-input/RESULTS.md)）。

Material入力はRawMaterial→metadataとしてpass順序・描画モード・shader／texture参照・combo・未評価constantを保持し、assetは開かない。Material9件を含む関連54試験、対象Clippy／format、Material oracle24件（成功18・双方拒否6）とImage oracle24件の照合が成功した。既知差10件は別枠で保持する。Imageとのprivate pass変換共有は既存公開型・規則を維持し、このmetadata単位は参照を開かず、後続JSON resolverとは別の境界。texture解決、binding、shader compile・描画・native adapter・製品接続は未実装（[Material入力記録](../../.cache/rewrite/p3-material-input/RESULTS.md)）。

後続P3入力統合はEffectの未解決material参照・pass route／bind／FBO宣言、Particle定義、SceneInput集約、TEX sidecarの更新候補を追加した。RawSceneは一度のbounded JSON parseからsettings／objectを集約し、選択されたParticle inlineを同じReadBudgetで型化する。先行wrapper／Scene単位のinline Raw未検証は当時の境界であり、現在は追加parse・二重課金なしで定義を検証する。sidecarは先頭sequenceから指定texture寸法への候補を計算するだけで、探索・既存Texへの適用は未接続（[入力統合記録](../../.cache/rewrite/p3-input-integration/RESULTS.md)）。

最終統合は関連114試験・11種類のoracle再生成／照合・対象Clippy／formatが成功し、親レビューを完了した。比較は各oracleの出力範囲に限り、stubは外部参照先の妥当性を証明しない。この入力集約単位では外部model／effect／material／child参照も未解決で、後続JSON resolverは下記のとおり。入力集約／resolver単体は親関係を解決しない。後続の独立SceneHierarchyは親IDの欠損・自己参照・循環を検査済みだが、製品接続と依存ID／FBO bindの解決は未完了。UserSettingは未評価で、simulation・native adapter・描画・製品接続は未完了。SceneInputを解決済みScene ASTやP3／Issue全体の合格とは扱わない。

独立Scene JSON resolverはDirectory／PKGをproject→scene.pkg→gifscene.pkg→common→任意callerの順で検索し、Image Model→Material、Effect→pass Material、Particle外部／inline定義→Materialを解決する。参照はマウントのルート相対、同名・同型文書は一度読み共有する。文書／参照／読取上限と取消を検査し、読取済みJSONを二重課金しない。instance texture候補は入力に残し共有Materialへ適用しない。関連189試験・C++ graph13比較・source oracle8比較、対象Clippy／formatが成功した。Particle欠損時のstrict error3件はC++続行との差として別枠（[resolver記録](../../.cache/rewrite/p3-scene-resolver/RESULTS.md)、[読み取り元](../../.cache/rewrite/p3-asset-sources/RESULTS.md)）。

Raw入力単体は引き続き参照を開かない。後続のpuppet MDL対応を除き、resolverも子Particle・Effect dependencies・TEX／shader／font／sound、親関係・評価・native adapter・app描画接続はこのresolverの対象外で、後続の独立階層評価を含めても解決済みScene全体やP3合格を示さない。

後続resolverはModelのpuppet参照から既知形式MDLのCPU mesh／bone／clipを読み、同じ論理名をモデル間で共有する。Imageごとのanimation layerは未評価のまま保持し、読取バイトを二重課金しない。関連196試験・対象Clippy／format、実ImagePlan::loadImagePuppet／PuppetParserとの6一致、既存graph13比較回帰が成功した。C++が空meshで続行する空名・欠損・破損の3件はRustのstrict errorと分けて記録する。この単位時点では階層評価も未対応だった。このresolver単位ではadapter・製品接続も未対応だった。MDLV0017/0019・TEX・子Particleは未完了で、RawModel単体の非読込契約は変わらない（[puppet asset記録](../../.cache/rewrite/p3-puppet-assets/RESULTS.md)）。

独立SceneHierarchyは親IDと処理順を確定し、呼出側がproperty／script処理後に確定したsnapshotから親子変換と祖先AND可視性を返す。専用9件を含む関連205試験・対象Clippy／formatと、C++変換6ケース／9snapshot比較が成功した。祖先ANDは現C++の自身のみの可視性とは意図的に異なり、別期待値で検証する。Raw入力／resolver自体は評価しない。この独立評価単位ではnative adapterとapp描画接続は未対応だった。property／script評価のRust移行、別変換を使うParticle描画、#731全体は未完了（[階層評価記録](../../.cache/rewrite/p3-hierarchy-evaluation/RESULTS.md)）。

独立CPU puppet／frame評価は呼出側が確定したローカル値・layer・時刻から、親子変換・継承可視性・Imageのスキニング済み頂点を集約する。関連217試験・対象Clippy／formatが成功し、C++ puppet30ケース、Scene集約29ケースを比較した。集約はScene ABIに合わせ負時刻を除外する。有限値・出力合算上限・Scene識別子／世代・取消を検査し、全件成功後だけ所有結果を返す。部分結果や公開順制御は提供しない。Raw／resolver自体は未評価で、この独立評価単位にはproperty／scriptの入力確定時点・native adapter・app接続・Particle描画を含めなかった。#731全体は未完了（[frame評価記録](../../.cache/rewrite/p3-frame-evaluation/RESULTS.md)、[puppet評価記録](../../.cache/rewrite/p3-puppet-evaluation/RESULTS.md)）。

後続の native 評価接続では、App の準備ワーカーが Rust 評価器を作り、描画スレッドで初回描画前に登録する。C++ script 反映後の入力から親子変換・Image／Text の継承可視性・Image のパペット頂点を評価し、Text 専用 script による変更だけ同一フレーム内で再評価する。登録時は保持済み MDL ダイジェストと頂点数を照合する。追跡する準備データには固定232 MiBを予約し、空きが足りなければ小規模 Scene でも拒否する。準備後は保持データと描画時作業領域の見積もりへ縮小する。この予約は全ヒープの測定値や上限ではない。

Scene のCPU関連227試験とApp project 12試験が成功した。RTX 4070の実機Xwayland専用FBOで評価失敗と次フレームの回復、Text の revision、MDL削除後の登録と外部poseの画素を確認した。修正後のllvmpipe試験は約3秒で成功。隔離nested niriの単一出力ではApp実描画1件が0.42秒で成功し、継承可視性の画素と停止後の追跡CPU／GPU予算0を確認した。Imageのジオメトリ／FBO寸法とTextの初期フォントサイズは旧初期変換に依存する。Particle評価、C++ SceneScript、TEX経路も残る。本番3出力・AV・性能・P3全体は未合格（[接続と検証の記録](../../.cache/rewrite/p3-native-evaluation/RESULTS.md)、[ABI契約](../SCENE_ABI.md#rust-フレーム評価器の登録)）。

後続の初回ポーズ修正では、Image生成時の旧スキニングを除き、Rust評価器を登録したSceneは初回可視描画から外部ポーズを転送する。旧同期経路の静的メッシュは初回可視描画で1回だけ計算・転送する。Xvfb／llvmpipeのRedは生成時の旧スキニングを検出して4秒で失敗し、Greenは外部評価時の旧スキニング0回と両経路の画素を確認して3秒で成功した。CPUのpacket／ABI契約2件と独立レビューも通過。先行のXwayland成功は前の差分の記録で、今回の差分は実機未再試験。MDLV0017の静的モデルと0019の骨格を調査したが、該当Issueの素材は未確認で、受理形式とIssueの判定は従来どおり（[初回ポーズ記録](../../.cache/rewrite/p3-puppet-first-pose/RESULTS.md)、[MDL調査](../../.cache/rewrite/p3-puppet-first-pose/MDL-EVIDENCE.md)）。

後続の既知MDLメッシュ移管では、AppがRust評価器と同じMDLからLWMP v1を作り、native CPU計画が元ファイルを再読込せずにUV・インデックスを取り込む。描画には外部評価ポーズを要求する。パケットはキュー上限に含め、CPU計画の作成直後にパケットとその予約を解放する。回帰試験では修正前のshader変換中に空LWMP分の32バイトが残ることを検出し、修正後は変換前に返却されることを確認した（[予約寿命の追補](../../.cache/rewrite/p3-mesh-assets/LIFETIME-FOLLOWUP.md)）。nativeメッシュの見積もり予約はplanからセッションへ引き継ぎ、停止・破棄時に返す。固定232 MiBの準備枠は維持する。予約は追跡対象の見積もりで、全ヒープやRSSの測定とは区別する。

Rust encoder／評価24件、native契約2件、Rust/C ABIレイアウト2件、scheduler27件、App準備13件が成功した。Appの初回並列試験は取消fixtureの待機期限で失敗し、同期方法の修正後に並列13件が通った。MDL削除後に描画パスを生成できたのはCPU計画試験。別の隔離nested niri描画1件は0.60秒で成功し、画素と停止後の追跡CPU／GPU予算0を確認した。旧CLI、nativeのJSON／TEX処理と初期変換、MDLV0017／0019の対応は残る（[メッシュ移管の検証記録](../../.cache/rewrite/p3-mesh-assets/RESULTS.md)）。

5パッチのうちeffect-before-skinは、AV診断無効の通常SceneBackendを専用nested niriで検証した。各ケースの同一フレーム内で元位置x80と外側x128は背景色、移動先x104／119はmirrorありで青緑、mirrorを外した対照で橙だった。並行実装の途中状態での初回ビルド失敗を保持し、最終試験は1.48秒で成功。停止後の追跡CPU／GPU予算0と専用プロセス回収を確認した。全画素比較、他4パッチの全挙動、daemon／CLI経由、本番3出力は別途検証が必要（[effect-before-skinの検証記録](../../.cache/rewrite/p3-effect-before-skin/RESULTS.md)）。

### Wallpaper Engine 本体の MDL 読込分岐（2026-11-14）

対象はローカル Steam App `431960`、build `26168761`、`version.json` の版 `2.8.42`（x64 PE の FileVersion `2.8.0.42`）。`steamapps/common/wallpaper_engine/wallpaper64.exe` の SHA-256 は `40e2ce021e9352324fadb3b8f72b8ba2a7ee95b71cc571d5b9f84be75cd993b0`。以下の命令アドレスは PE の優先 ImageBase `0x140000000` を使った静的アドレス。

**直接確認**

- `0x1401d5ba6` と `0x1401fbedd` は、非NULLの取得バッファと長さを共通の処理 `0x140261880` に渡す。この処理は先頭のNUL終端文字列を読み、`0x1402618cc–0x1402618de` でその4バイト目の直後を10進変換して `edi` に保持する（変換の基数は `0x1402c8314`）。
- 下表の3素材はいずれも `0x140261911` の件数が1。各レコードの `0x1402619a6` では17と19がともに版17以上の経路に入り、32ビット浮動小数点を6個読み、続けて `0x140261a1e` から4バイト値を読む。版21以上と23以上の追加読込は `0x140261b61` と `0x140261bd7` で飛ばす。`0x140262382` の版13以上の後続処理には両方が進む。
- `0x140261a3a–0x140261b2b` は、4バイト値をビットマスクとして、`.rdata` のマスク表 `0x140484a20` と幅の表 `0x1404849b0` を使って幅を合計する。`0x140261b3d` と `0x140261b55` は4バイト長付きのデータを2回読む（読込関数 `0x14009c5c0`）。
- 同じ関数は `0x1402624af` と `0x140263970` でそれぞれ `MDLS` と `MDLA` の4バイトを比較し、後続の数字を別に変換する。骨格の版2は `0x1402625c6` の版2以上の分岐に進む。アニメーションの版5は `0x140264d03` の追加読込に入り、`0x140264e05` の版6以上の追加読込を飛ばす。

ローカル素材のバイト列を上記のヘッダー読込順で照合した。オフセットはモデル先頭からの10進バイト位置。長さ欄は長さフィールドを除く。

| 素材 | マスクの位置と値 | 1番目のデータ | 2番目のデータ | 後続マーカー |
| --- | --- | --- | --- | --- |
| 0017 付属 `assets/models/editor/camera/camera.mdl` | 97、`0x0000000f` | 105、33,216 B = 692 × 48 | 33,325、3,342 B = 1,671 × 2 | MDLS／MDLA なし |
| 0019 Workshop `3232289987` の後髪モデル | 71、`0x0180000f` | 79、480 B = 6 × 80 | 563、24 B = 12 × 2 | `MDLS0002` 587、`MDLA0005` 775 |
| 0019 Workshop `3250881746` の `sora_puppet.mdl` | 69、`0x0180000f` | 77、163,840 B = 2,048 × 80 | 163,921、22,470 B = 11,235 × 2 | `MDLS0002` 186,391、`MDLA0005` 188,197 |

素材の SHA-256 は camera が `fe23dea9add22aca27e63f9f51726b283bf287cf7fd79925638a5849aafa0e91`、後髪モデルが `05b20eb310b55c0e9287a9b51ac91547887ca219b8d3f7cff52ade4bd127bcdf`（`scene.pkg` の 44,719,853 から 5,227 B）、sora が `aab5367a23bc95150416b1a70defd67b2666b9b493e2a28e171e08a106678b05`（同 6,900,779 から 223,629 B）。命令は `objdump -d -M intel`、テーブルの実バイトは `objdump -s` で上記アドレスを指定して照合できる。

**推定** — 後段のマスクから計算した幅を頂点のストライドと解釈すると、3素材の48／80バイトの頂点列と整合する。後続列の値は16ビットの頂点インデックスとして範囲内に収まる。6個の float は camera では頂点先頭3成分の各軸最小・最大に一致するが、0019の2素材ではすべてゼロ。各属性の名前、先行するマスクの役割、6個の float の一般的な意味は未確定。

現行 Rust パーサーは対応する MDLV のマーカーから頂点幅を選び、0017／0019 を未対応として扱う。[既知形式の文書](../formats/rendering/MDL_FILES.md)はこの Linux 側の読込方式を記述している。今回の本体調査で得たマスクと版分岐を、追加形式の fixture を作る際の根拠にする。

**未解明** — 呼出箇所から描画までの経路と、上記素材の実行時のロード成功は未確認。0017 のアニメーション付き素材と #626／#669 の報告対象素材はローカル未配置。骨格末尾とクリップ境界は次節、ボーン変換・補間・レイヤー・エフェクト順の独立した参照値は残件。Rust の MDLV0017／0019 対応と対象 Issue は未完了で、本体との画素互換は未検証。

#### MDLS0002 の末尾と MDLA0005 のクリップ境界

上記と同じ Steam build `26168761` の `wallpaper64.exe` と MDLV0019 の Workshop 2素材を使用。実行ファイルと両素材は上記 SHA-256 を照合した。表の素材オフセットは MDL 先頭からの10進バイト位置で、範囲は開始を含み終了を含まない。命令アドレスは同じ PE ImageBase に基づく。

**MDLS0002 の直接確認** — 骨数を `0x1402624f4` で読み、`0x140262545–0x140262588` は各骨について NUL 終端文字列、4バイト値2個、4バイト長付きのデータ、NUL 終端文字列の順に読む。両素材では各データ長が64、後続文字列が空で、骨レコードの終了位置は1骨の後髪が682、8骨の sora が187032。MDLS マーカー直後の4バイト値は775／188197で、次の MDLA 先頭と一致する。`0x140261770` はこの値を入力長で上限処理して基点に足し、別フィールドに保存する。その場で読込カーソルが進むのは4バイト。

| 末尾の読込と命令アドレス | 後髪 `3232289987` | sora `3250881746` |
| --- | --- | --- |
| u16 件数 `0x1402625d5` | 682 = 0 | 187032 = 0 |
| 1バイトフラグ `0x14026273b`。非ゼロなら骨数に応じて64バイトずつ読む `0x140262780–0x1402627d2` | 684 = 0 | 187034 = 1、[187035, 187547) に8 × 64 B |
| u32 件数 `0x14026285f`、u16 件数2個 `0x140262a19`、`0x140262bfe` | 685、689、691 はすべて0 | 187547、187551、187553 はすべて0 |
| 1バイトフラグ `0x140263430`。非ゼロなら骨ごとに12 + 64バイトを読む `0x140263595–0x1402635e6` | 693 = 1、[694, 770) に1 × 76 B | 187555 = 1、[187556, 188164) に8 × 76 B |
| 1バイトフラグ `0x14026360d`。非ゼロなら骨ごとに u32 を読む `0x140263783` | 770 = 1、[771, 775) は [0] | 188164 = 1、[188165, 188197) は [0, 1, 2, 3, 4, 5, 6, 7] |

版2は `0x1402637b2` で版3以上の追加読込を飛ばす。上の読込幅を足すと、骨レコード後の93／1,165バイトを消費し、それぞれ775／188197の `MDLA0005` に到達する。

**MDLA0005 の直接確認** — マーカー後の u32 は5226／223628、クリップ数は1／2（`0x1402639a8`、`0x1402639b2`）。各クリップは8バイト値、NUL 終端文字列2個、float 1個、u32 3個を読み、主トラックを4バイト値、4バイト長、データの順に読む（`0x1402639de–0x140263a4d`、`0x140263a90–0x140263b06`）。後髪は4,356バイトのトラック1件、sora は各クリップに2,196バイトのトラック8件。版2以上の追加トラック読込は、両素材で MDLS 由来の件数がゼロのため通らない（`0x140263cd5–0x140263cfc`、`0x140263e7b–0x140263e87`）。

| 主トラック後の読込と命令アドレス | 後髪 | sora 第1クリップ | sora 第2クリップ |
| --- | --- | --- | --- |
| 版3以上の u32 件数 `0x14026468d` | 5192 | 205887 | 223594 |
| 版3以上と版4以上の1バイトフラグ `0x140264838`、`0x140264a1e` | 5196、5197 | 205891、205892 | 223598、223599 |
| 版5以上の float 6個 `0x140264d03–0x140264df8` | [5198, 5222) | [205893, 205917) | [223600, 223624) |
| 末尾の u32 件数 `0x14026536d` | 5222 | 205917 | 223624 |
| 読込後の位置 | 5226、NUL | 205921、第2クリップ先頭 | 223628、NUL |

表の件数、フラグ、float は3クリップともすべてゼロ。版5は `0x140264e05` で版6以上の追加フラグを飛ばす。クリップヘッダーの `[rbp+0xc0]` に保存された u32 もゼロで、`0x140264fc9` の bit 0 による追加読込を通らない。末尾件数が正なら `0x140265390–0x140265486` が float と NUL 終端文字列を反復して読む。末尾を読んだ後に `0x140265556–0x14026556b` が次のクリップの有無を判定するため、最終クリップにも同じ読込がある。

**推定** — MDLS の64バイト列は行列、最後の u32 列は骨インデックスに見える。どの座標空間の行列か、インデックスの参照先は利用側の追跡が必要。MDLA で観測した34バイトは、この3クリップの件数とフラグがゼロのときの読込幅。現行 Rust の MDLA0006 用の固定35バイト処理を版5に転用する根拠にはならない。

**未解明** — MDLS の非ゼロ件数で読むレコードの全形式、12バイト値と行列の用途、MDLA の追加データと末尾の float／文字列の意味、最終 NUL の後続処理は未検証。ここで確認したのは静的命令と素材内オフセットの対応。実行時のロード、Rust の対応、ボーン評価、本体との画素互換は未検証。

#### sora の基準姿勢と MDLS0002 末尾配列の利用先

同じ build `26168761` と sora 素材を使用。以下のオフセットは MDL 先頭からの10進値で、骨番号は0始まり。

- 本体の `0x1401d6e20–0x1401d6f45` は親の合成済み行列とローカル行列を掛ける。sora のデータを当てはめると候補の別配列は空なので、`0x1401d6e40` で主骨行列（`186421 + 78 × 骨番号`）を選ぶ。`0x1401d6f83` で合成結果を逆行列関数 `0x14005f730` に渡す。別経路の `0x1401d43cd` では逆行列と現在の骨行列を合成する。現行 Rust も主骨行列から逆バインドを作り、現在のワールド行列と掛ける。[Rust の逆バインド生成](../../crates/scene/src/input/mdl.rs) · [Rust のスキニング](../../crates/scene/src/evaluation/puppet.rs)
- 末尾の64バイト列（`187035 + 64 × 骨番号`）は主骨行列と6骨でバイト一致する。骨4の X 移動は主骨 `186781` の −1749.0742 に対し末尾 `187339` で −259.6343、骨5は主骨 `186859` の −1106.3613 に対し末尾 `187403` で −114.8583。両クリップの先頭キーを8骨分照合し、末尾側の行列と平行移動・回転・スケールが一致した。アニメーション側の基準姿勢とみられるが、格納後の参照命令や加算レイヤーでの利用は未確認。
- 末尾の76バイト列（`187556 + 76 × 骨番号`）は `0x1401d70ed–0x1401d71fb` で先頭の float 成分と後続行列を読み、階層合成行列と組み合わせて座標を計算する。座標判定後の `0x1401d7437` は対象レコードに骨番号を書き込む。別経路の `0x1401d4920–0x1401d4986` と `0x1401d4ab8–0x1401d4aca` も先頭3 float と後続行列を演算に使う。骨に紐づく判定領域の候補で、各 float の用途と最終頂点への寄与は未確認。

上記は命令と素材バイト列の照合結果。sora の実行時の到達経路、最終頂点、本体との画素互換は未検証。

## 限定実証の結果（2026-11-13）

NVIDIA RTX 4070／595.71.05、OpenGL 3.3、Scene 描画だけ現行 C ABI を使用し、転送・Rust EGL・CEF・シェーダー変換は個別の試作で測定した。製品の3出力 present、Rust の非同期シェーダー準備、CEF／GPUI の統合負荷は含まない。

| 試験 | 条件・結果 | 判断 |
| --- | --- | --- |
| Rust Xwayland/EGL・共有 GL | x11rb0.13.2／khronos-egl6.0.0／glow0.16.0／x11-dl2.21.0をCargo.lock固定。X11 platform明示、非表示windowと共有pbuffer。workerでcompile/link→fence/flush/clientWait後に公開。20プロセス×20描画で400/400期待画素一致、GL error0 | 準備側で完了を待ってから公開する方式を採用。ドライバー競合の無停止保証ではない |
| 決定的なScene描画 | authored-size、puppet-effects、静的Steam ID 3452980452。1920×1080、1／3セッション、固定時刻1秒、30フレームwarmup＋180標本、各3回。描画後glFinish。追加の3セッション各3回で先頭画像hashを比較し、さらに各3回の先頭RGBA画像全体のバイト比較も一致 | 各実行の4時点（0・60・120・179）では先頭画像との画素差0。180標本は時間測定。3セッション p95 は最大1.614ms、p99最大2.683ms。短時間の基準値で、present・音声は対象外 |
| Scene の生成 | 上記の初回18実行。生成後glFinishまで約2.8〜210ms、プロセス peak RSS 最大308,656 KiB | 生成はシェーダーだけでなく読込等を含む。キャッシュはドライバー／OSに依存しcold性能としない |
| CPU画像転送 | Xwayland/EGL、独立3テクスチャに1080p RGBA8 upload＋別FBOの640×360 readback、組の末尾でglFinish。60 warmup＋1000標本×3回 | p95 6.562〜7.344ms、p99 8.036〜8.798ms。共有メモリ初期実装を維持。実プロセス間コピー・CEF・GUI・合成は未計測 |
| 直接 GLSL の反例 | GLSL330 の float 配列添字は NVIDIA でコンパイル失敗。現行フォークの往復で int キャストが付き、補正形は成功 | 直接投入への置換条件を満たさず、往復変換を維持する |
| CEF PCM とゲイン | 固定 CEF135、WebAudio440Hz、44.1kHz／2ch／1024frame、120packet取得。PCMをファイル経由で隔離PulseAudioへ再生しmonitor録音 | gain0 RMS0、gain0.5 RMS0.0247637、gain1 RMS0.0495209。PCM経由ゲインを選定。ライブ転送・フェード・描画成功を証明する試験ではない |

Python ctypesで同じテクスチャを使い各転送ごとにglFinishした予備試験は50標本でp95 14.091msだった。独立テクスチャ・組単位同期のC試験とは条件が異なるため混ぜず、同期頻度と資源競合で予算超過し得る根拠として残す。CEF音声の試作ではGPU初期化エラーも出ており、音声callbackの証拠をWeb描画の合格に転用しない。CEF通常出力のmonitor録音は取得窓が不安定で、漏れ・二重出力なしとは判定しない。Rust EGL は既定 EGL_PLATFORM=wayland のまま明示 X11 platform で成功した。裸の libEGL.so ロードは失敗したため Nix 管理のパス指定が必要。

未完了は、実際の非同期準備中のフレーム時間、CEFの正式AV同期・統合時の二重出力防止、共有メモリとGPUIを含む統合転送、各キャッシュ条件の製品切替時間、画面切断・再接続と耐久試験。これらは[受け入れ条件の固定閾値](ACCEPTANCE.md#固定した既定値と合否閾値2026-11-13)で実装時に検証する。

測定ソース・生ログ・Cargo.lock・バイナリ／素材のSHA-256・再実行手順は[ローカル実証記録](/home/t4ko/.codex/visualizations/2026/11/12/01a1cfd5-f5b2-7fe0-abb6-7c1aee26bc33/architecture-probes/README.md)に保存した。このパスは測定ホスト固有で、リポジトリには実壁紙素材を同梱しない。
