# CH32V003 検証用firmware

[sense](https://github.com/donebell/sense)の検出器を、CH32V003F4P6のADC入力で動かす。依存はGitコミット固定で、このリポジトリ単独でビルドできる。クロスビルドのみ確認済みで、実機動作は未検証。

## 配線

| 信号 | ピン（F4P6 / TSSOP20） | 用途 |
| --- | --- | --- |
| マイクアンプ出力 | PA1 / 5番 | ADC1 IN1。0〜VDD、中央をVDD/2にバイアス |
| 調理完了LED | PD2 / 19番 | 検出時にHigh、約1秒点灯 |
| 忘れ防止LED | PD0 / 8番 | 検出時にHigh、約1秒点灯 |
| 処理時間観測 | PD4 / 1番 | `Detector::push`実行中High |
| WCH-LinkE SWDIO/TMS | PD1 / 18番 | 書き込み・RTT |
| 電源・GND | VDD / 9番、VSS / 7番 | 例：3.3 V。プローブとGNDを共通化 |

LEDは各GPIO→電流制限抵抗→LED→GNDのアクティブHigh接続を想定する。基板上のLEDには別途ジャンパーが必要な場合がある。実際の基板・パッケージの回路図も確認すること。PA1を使うので外部水晶は使わず、内部HSI＋PLLで48 MHz動作にする。

マイクの生信号を直接接続せず、アンプ・DCバイアス・折り返し防止フィルターを通す。入力は常に0〜VDDに収め、負電圧・過電圧を加えない。電子レンジ内部や商用電源配線には接続しない。

## ビルド・書き込み

```sh
git clone https://github.com/donebell/firmware.git
cd firmware
rustup show
cargo build --release --locked
```

`rust-toolchain.toml`でnightlyを日付固定し、`.cargo/config.toml`でカスタムRV32ECターゲットと`build-std = ["core"]`を選択する。nightlyの更新でターゲットJSONの形式が変わることがある。

書き込みとRTT表示には、RISC-VモードのWCH-LinkEとCH32V003対応のprobe-rsが必要。

```sh
cargo install probe-rs-tools --locked
cargo run --release --locked
```

`cargo run`は接続先のFlashを書き換える。runnerは参考プロジェクトと同じ`probe-rs run --chip ch32v003 --speed 2000`。この環境にはprobe-rsがないため、書き込み・実機動作は未確認。

## 動作と確認項目

- TIM2の8 kHz割り込みでADCをソフトウェアトリガーし、10-bit値から512を引いて`sense`へ渡す。ADCクロックは48 MHz / 8 = 6 MHz、サンプル時間は73サイクル。起動時にADC校正を行う。
- 割り込みでは取得だけを行い、128サンプル（16 ms）のキューを介してメインループで解析する。ハードウェアトリガー＋DMAではないので、割り込み遅延によるジッターは実測が必要。
- 起動後0.5秒は背景校正。対象音が鳴っていない状態で起動する。
- RTTに`cooking sample=...`または`reminder sample=...`を出し、対応するLEDを点灯する。サンプル番号は直近の検出器初期化からの値で、8,000で割ると秒になる。
- RTTは128バイト・非ブロッキング。未接続やホストの読み取り遅延でログが欠けても、取得は継続する。フォーマット処理で長時間割り込みを止めないよう、RTTチャネルをメインループで直接所有する。
- キューがあふれると`overrun: N; detector reset`を出し、キュー・検出器を破棄して背景校正からやり直す。このログが出る状態では正常に連続検出できていない。
- PD4をオシロスコープで観測すると、32サンプルごとの重い解析処理を確認できる。High幅にはADC割り込みの時間も含む。解析は平均4 ms以内に完了し、キューがあふれないことを確認する。125 µsの割り込み処理時間・ジッター、ADC実効レートも別途確認する。
- `sense`の試作版u32サンプル時計の周回を避けるため、24時間の入力ごとに検出器を再初期化する。その境界で音列を見失い、再び0.5秒の背景校正が入る。無停止運用向けの方式ではない。
- スピーカー出力・自己音の抑制は未実装。今回はLED／RTTによる検出検証のみ。

releaseビルドのFlash使用量は9,846バイト（ベクター・コード・定数・data初期値）、静的RAMは736バイト（data＋bss）。残り1,312バイトはスタック用で、これにはメイン側の検出器・一時配列と割り込みのスタックも含まれる。**静的RAMだけで十分と判断せず、実機でスタック余裕と処理時間を確認すること。** `output.map`にリンク結果を出力する。

## PC上のキューテスト

クロス用の`.cargo/config.toml`が適用されない親ディレクトリから実行する（以下はLinux x86_64）。

```sh
cd ..
cargo +stable test --locked --manifest-path firmware/Cargo.toml --lib --target x86_64-unknown-linux-gnu
```

FIFOの周回と、オーバーラン時の履歴破棄・復帰を確認する。音検出のテストは従来どおり`sense`・`pc`で実行できる。

## 関連リポジトリ

- [sense](https://github.com/donebell/sense): 共通検出ライブラリ
- [pc](https://github.com/donebell/pc): PC解析・録音回帰テスト

ライセンスは未設定（再利用条件は別途確認）。
