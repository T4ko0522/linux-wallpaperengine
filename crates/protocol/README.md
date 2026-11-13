# wallpaperengine-protocol

GUI／CLIと実行プロセスの制御契約。描画・FFI・socket接続先の探索には依存しない。実装済みなのは型、引数検証、JSON encode/decode、framingであり、操作を実行するdaemonやクライアントの再接続管理ではない。

## Wire v1

1 frame は **4 byte unsigned big-endian本文長 + UTF-8 JSON本文**。本文長はprefixを含まず、文字数ではなくバイト数。最大1,048,576 bytes。空本文は不正。圧縮・BOM・画像本体は扱わない。

```json
{"version":1,"message":{"type":"request","id":"q1","scope":null,"operation":{"op":"status"}}}
```

未知の版・操作・フィールド、重複した構造体フィールド、不正UTF-8／JSON、型違いを拒否する。ID・パスは空文字とNULを拒否する。RequestId／BootId／ClientId／SessionIdは最大128 UTF-8 bytes（`MAX_OPAQUE_ID_BYTES`）。RequestKeyの文字列合計は最大384 bytesで、4096件でも文字列本体は最大1.5 MiB。構造体・allocator・本文・結果の保持容量は別にruntimeで管理する。FilePath・PropertyName・OutputId・WorkshopIdには短い128 byte制限を適用せず、本文上限の範囲で扱う。寸法は非ゼロu32、撮影時刻は非負整数u64のミリ秒、数値プロパティは有限f64。出力集合とプロパティ名の重複を拒否する。壁紙プロジェクト固有の範囲・選択肢、パスの存在・権限、実際に確保可能な画像寸法はruntimeで検証する。

`decode(body)` は本文を検証し、`ValidatedMessage`を返す。`validate(Message)`はローカル構築した型の引数を検証する。`encode(&ValidatedMessage)`は本文サイズを確認してprefix付きbytesを返す。runtimeの処理入口では`ValidatedMessage`を受け、`message()`で参照または`into_message()`で取り出す。serdeによる`Message`の直接デシリアライズはこの入口の代用にしない。

`Decoder::feed(bytes)`は一つのメッセージまでの消費byte数と完成メッセージを返す。残りのbytesは次のfeedへ渡す。EOF時は`finish()`で途中のprefix/bodyがないことを確認する。エラー後は接続を閉じる。最大一つの本文のみ保持し、不正frame後の再同期を推測しない。

ローカルの`Error`はUnsupportedVersion、Oversized、Utf8、Json、Invalid、Io、Truncated、Poisonedを区別する。wire上の拒否・操作失敗は別の`ProtocolError { code, message }`で表し、コードと表示用説明を分離する。

`read_message(&mut Read)`はblocking用で、frame境界のEOFだけ`Ok(None)`、途中EOFは`Error::Truncated`。非blockingの受信は`Decoder`を使う。`FrameWriter::write_to`はpartial writeとInterruptedを処理し、WouldBlockでもoffsetを保持する。同じwriterで再開し、別frameと混在させない。flush、送信キュー上限、タイムアウトは呼出側で管理する。

## 要求と結果

| 型 | 意味 |
| --- | --- |
| `Request` | クライアントが生成したID、任意のscope、型付き操作 |
| `Accepted` | boot/client/requestの完全なキーで受付を通知 |
| `Completed` | 受付済み要求の成功・失敗・キャンセル |
| `Rejected` | 受付前の拒否。IDを読めない場合はnull |
| `Reply` | client発行、status、result、resync、プロパティ一覧の照会結果 |
| `StateChanged` | 直前cursorと次revisionの全状態 |
| `ResyncRequired` | 通知欠落・あふれ・再起動による再取得要求 |

`RequestId`は`ClientScope { boot_id, client_id }`の範囲で一意。`RequestKey`はこのscopeと要求IDを組にする。`ClientLease`はserver発行のscopeと、そのbootの単調時刻ミリ秒で表した有効期限を持つ。client発行応答には現在のserver時刻も含む。壁時計で期限を推測しない。変更操作にはscopeが必須だが、その有効性の確認・重複内容比較・実行済み印の保持はruntimeの責務。

再接続時は同一ユーザーの接続認証を行い、有効なscopeを再利用できる。`status`・`result`・`resync`はscopeなしでも要求でき、`result.target`に旧boot／期限切れclientのキーを指定できる。`ResultState`はpending、terminal、unknownを区別する。unknownはterminal failureではなく、変更操作を自動再実行する根拠にもならない。client発行を除く照会はlease期限を延長しない。

`select.target`は`SelectionTarget::Independent`（各画面に独立セッション）と`Span`（全指定画面で一セッション）を明示する。保存済み／表示中の`Assignment`にもtargetとwallpaperを含め、停止後もspan構成を復元できる。`window.geometry`はsizeと任意のpositionを持ち、positionのx/yは符号付きi32で負座標を保持する。positionがnullなら配置を指定しない。

変更操作は`select`、`stop`、`resume`、`cancel`、最新保存設定を適用する`retry`、要求世代付き`retry_save`、`window`、`screenshot`、`set_properties`、`open_preview`、`close_preview`。`list_properties`は描画不要の照会。キャンセル要求の成功は`CancelRequested`であり、元要求のキャンセル完了とは別。完了済み対象には`AlreadyCompleted`を返せる。フェード開始後の拒否は`ApplyStarted`。

`Failed { effect: AppliedNotSaved, .. }`で適用済み・保存失敗を表す。Snapshotではsaved/displayedとsaved_intent/current_intentを分離し、保存失敗後の停止や未保存表示を保持できる。`RequestGeneration`、`ConfigGeneration`、`Revision`は別型。

`resync`は状態取得とその後の通知購読を原子的に行う契約。`Resynced`のcursorを基準に、次の通知のpreviousが手元のcursorと一致し、次cursorの`follows()`がtrueであることを確認する。欠落・boot変更・overflowでは再同期する。`StateChanged`は差分でなく全状態なので、独自のpatch適用規則はない。

プレビューのmuted省略時はtrue。接続に所有させ、切断時に回収する。画像はこの契約に含めず共有メモリで運ぶ。共有画像のFD受渡し／公開・返却は後続の実装単位。

## runtime担当が実装する境界

同一ユーザー認証、socket寿命、clientの発行・期限・容量、要求IDの冪等性、状態機械、競合・取消・保存、結果履歴、通知キュー、CLI終了コード、全ネイティブ操作は未実装。型が存在する操作を成功と返すstubはない。受付後の単一terminal結果やsnapshot取得と購読の原子性は、このcrateだけでは保証しない。

直接依存はserde（厳密な型付き境界）とserde_json（JSON、版を先に調べる借用RawValue）だけ。汎用JSON Valueや非同期runtimeは公開APIに含めない。Rust 2024の言語下限としてrust-version 1.85を宣言し、固定Nix環境のRust 1.95で検証した。1.85実機検証は未実施。

```sh
nix develop path:. -c cargo test -p wallpaperengine-protocol --locked
nix develop path:. -c cargo fmt -p wallpaperengine-protocol --check
nix develop path:. -c cargo clippy -p wallpaperengine-protocol --all-targets --locked -- -D warnings
```
