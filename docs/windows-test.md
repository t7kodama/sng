# Windows 実機テスト — Claude Code 向けの手順書

`sng`（複数の AI エージェントを 1 つの端末で動かす TUI ツール）を、本物の Windows 機で確かめる。
GitHub の検証機では自動テストが通っている。**実機でしか分からないこと**、つまり Windows Terminal での見え方、マウス、日本語入力、FLOW の操作感、本物の Claude Code との組み合わせを調べるのが目的。

あなた（Claude）は準備、記録の確認、判定を受け持つ。画面を見て操作するのは利用者。

## 守ること

- **利用者が使用中の `sng` に触れない。** 素の `sng stop` は本物のエージェントを全部終わらせる。テスト用のサーバーは、必ず下の `open.cmd` か `real.cmd`（`SNG_DIR` を分けてある）を通して操作する
- 作業場所は `%USERPROFILE%\sng-test` と `%TEMP%\sng-stage` だけ。利用者のプロジェクトや設定ファイルは変更しない
- 何かをインストールする前、利用者の Claude の利用枠を使う前（手順 6）、最後にフォルダを消す前には確認を取る
- コードは直さない。commit も push もしない。見つけた問題は再現手順にして報告する
- `sng` の画面を自分のツールの中で開かない（端末が要るので動かない）。利用者の Windows Terminal で開いてもらう
- 利用者への依頼は **1 回に 1 つ**。何をして、どうなれば正しいかを短く書き、返事を待つ
- 報告書に、ユーザー名、マシン名、個人のパス、鍵を書かない（`<user>` などに置き換える）

## 1. 準備

```powershell
$W = "$env:USERPROFILE\sng-test"
git clone https://github.com/t7kodama/sng.git "$W\sng"     # 既にあれば git pull
Get-Process sng -ErrorAction SilentlyContinue | Format-Table Id, StartTime, Path   # 利用者のもの。控えて、触れない
```

実行ファイルは、次の上から順に使えるもので用意する。

1. `cargo` がある（Rust 1.89 以降）: `cd "$W\sng"; cargo build --release --workspace`
2. `gh` がログイン済み: 最新の成功した CI から取る
   ```powershell
   $run = gh run list -R t7kodama/sng --branch main --event workflow_dispatch --status success --limit 1 --json databaseId --jq '.[0].databaseId'
   gh run download $run -R t7kodama/sng -n sng-Windows-X64 -D "$W\bin"      # sng.exe と actor.exe
   ```
3. どちらも無い: 利用者に、GitHub の Actions で手動実行（workflow_dispatch）された最新の成功から `sng-Windows-X64` を落として `$W\bin` に展開してもらう

2 と 3 では、以下の `stage.ps1` に毎回 `-Sng "$W\bin\sng.exe" -Actor "$W\bin\actor.exe"` を付ける（`-Stop` のときも）。

**記録する**: Windows の版とビルド、Windows Terminal の版（`Get-AppxPackage Microsoft.WindowsTerminal`）、フォント、既定のシェル、日本語入力の種類、表示倍率、CPU とメモリ、`where.exe claude` の結果の種類（`claude.exe` か `claude.cmd` か）。

## 2. 自動テスト（cargo がある場合だけ）

```powershell
cd "$W\sng"
cargo build --workspace
$env:SNG_ACTOR = "$W\sng\target\debug\actor.exe"
1..3 | ForEach-Object { cargo test --test windows -- --nocapture }
cargo test --lib
Remove-Item Env:SNG_ACTOR
```

3 回とも 7 件成功し、`skipped` と出ないこと。

## 3. 模擬エージェント 20 体と常駐

模擬エージェントは AI を使わない。作業しているふりをして、ときどき許可を求め（▲）、ときどき完了を報告する（◆）。

```powershell
powershell -ExecutionPolicy Bypass -File "$W\sng\tools\stage.ps1" -Count 20
& "$env:TEMP\sng-stage\open.cmd" ls            # 20 行
wt.exe -w new cmd /k "$env:TEMP\sng-stage\open.cmd"
```

- 利用者にウィンドウを `×` で閉じてもらう → `open.cmd ls` がまだ 20 行（エージェントは動き続ける）
- もう一度開くと元の画面に戻る
- `open.cmd new --name extra -- cmd.exe` で増え、`open.cmd kill extra` で減る

## 4. 画面と操作（利用者の目と手で）

ウィンドウは大きめ（200×55 文字くらい）にしてもらう。`ctrl+b` は「押して離し、次のキー」。

| | してもらうこと | 正しい結果 |
|---|---|---|
| 4-1 | トップ画面を 10 秒眺める | ブラックホールが滑らかに回る。枠線が途切れず、日本語の後ろがずれない |
| 4-2 | ウィンドウの大きさを何度か変え、最大化する | すぐ追従し、残像や崩れが残らない |
| 4-3 | カードをクリック → `ctrl+b` `space` | 端末が開き、トップへ戻る |
| 4-4 | 端末の中でホイールを上へ、次に何かキーを押す | さかのぼり、キーで最下部へ戻る |
| 4-5 | 文字をドラッグして離し、メモ帳に貼る | 選んだ文字がそのまま貼られる（日本語を含む行でも） |
| 4-6 | トップで `1` `2` と続けて押す | 12 番が開く |
| 4-7 | トップで `/`、`auth`、`enter` | auth が開く |
| 4-8 | `ctrl+b` `%`、一覧から Shell を選び、`dir` | 左右に分かれ、シェルが使える。`exit` で閉じる |
| 4-9 | `sng` 以外のウィンドウを 20 秒ほど使う | 返事待ちが出ると音か通知で知らせる |
| 4-10 | トップで `a`、`i`、短い文、`enter` | 宛先が欄の上に出て、「n 体に送りました」と出る |
| 4-11 | `ctrl+b` `?` と、画面下の表示 | 説明が日本語で読める |

## 5. FLOW と日本語入力（最重要）

打った文字が別の相手に届かないことを、記録で確かめる。模擬エージェントが受け取ったキーは `%TEMP%\sng-stage\keys.log` に `番号|キー` の形で残る。番号と名前の対応は次のとおり。

`1 api, 2 web, 3 infra, 4 billing, 5 search, 6 mobile, 7 ml-train, 8 docs, 9 auth, 10 gateway, 11 etl, 12 admin, 13 edge, 14 cms, 15 crm, 16 bi, 17 ops, 18 lab, 19 sdk, 20 cli`

始める前に `stage.ps1` をやり直して記録を空にする。

**5-1 普通の速さで 15 件。** トップで `space` を押して FLOW を始め、開いた相手に次のように答えてもらう。

- 赤い ▲（許可待ち）には `1`
- 緑の ◆（完了）には、**帯に出ている名前**（`claude:api` なら `api`）を打って `enter`

終わったら、記録の英字を番号ごとにつなげ、**その番号の名前と一致するか**を照合する。1 文字でも違えば誤送信で、最重要の不具合。前後の操作を詳しく聞き取る。

**5-2 わざと急ぐ。** 答えた直後も手を止めず、名前を打ち続けてもらう（10 件）。「無視しました」と出るのは正しい動き。照合は 5-1 と同じ。
ただし、画面が替わったことに気づかず **0.5 秒以上たってから打ち始めた**分が次の相手に届くのは、分かっている限界。不具合とは別に数え、起きやすさを記録する。赤い ▲ が文の途中や `enter` で承認された場合は、どんな打ち方でも不具合。

**5-3 日本語。** ◆ の相手に「ありがとう」と変換して確定し、`enter`。

- 変換中の文字と候補の一覧が、入力位置の近くに出る
- 記録に、その番号で `ありがとう` が 1 度だけ残る
- 確定後 5 秒手を止めても（`enter` の前）、画面が替わらない

**5-4 変換中の切り替え。** ▲ に `1` と答え、すぐ日本語を打ち始めて 3 秒ほど変換を続け、確定する。画面が替わっていたら「無視しました」と出て、記録に残らないのが正しい。次の相手の ▲ が勝手に承認されていないことも確かめる。

**5-5 操作感。** 次の相手が出る速さ、早すぎる／遅すぎる場面、`ctrl+]`（答えずに次へ）が効くか、`ctrl+b` `u`（1 つ戻る）を聞く。

## 6. 本物の Claude Code（利用枠を少し使う。**先に確認を取る**）

テスト専用のサーバーで、空のフォルダに 1〜2 セッションだけ動かす。

```powershell
powershell -ExecutionPolicy Bypass -File "$W\sng\tools\stage.ps1" -Stop
New-Item -ItemType Directory -Force "$W\real", "$W\empty1", "$W\empty2" | Out-Null
$sng = "$W\sng\target\release\sng.exe"      # または "$W\bin\sng.exe"
Set-Content -Encoding ascii -Path "$W\real.cmd" -Value "@echo off", "set SNG_PANE=", "set SNG_DIR=$W\real", "set SNG_CONFIG=$W\real\config.toml", "`"$sng`" %*"
$S = "$env:USERPROFILE\.claude\settings.json"; if (Test-Path $S) { (Get-FileHash $S).Hash }   # 控える
& "$W\real.cmd" new --name one --cwd "$W\empty1" -- claude
wt.exe -w new cmd /k "$W\real.cmd"
```

| | すること | 正しい結果 |
|---|---|---|
| 6-1 | 上の `new ... -- claude` | 起動する（`claude.cmd` の環境でも）。だめならエラー全文を控え、トップの `n` からも試す |
| 6-2 | 画面で `n` → Claude Code → フォルダに `empty2` | 2 つ目が起動する |
| 6-3 | 「hello.txt に hi と書いて」と頼む | 作業中は ●。許可を求めると ▲ になり、**何の許可か**がカードに出る |
| 6-4 | トップで `space`（FLOW）、許可を選ぶ | 承認され、終わると ◆ になる |
| 6-5 | `あ` を変換確定し、`\` と `enter` で改行、続きを打って 5 秒待つ | 送信前は画面が替わらず、帯に「✎ 未送信の文があります」 |
| 6-6 | メモ帳から 3 行の文を貼る | 1 つの文として入力欄に入り、途中で送信されない |
| 6-7 | `shift+enter` | 改行になるか、送信されるかを記録（届かないことがある。既知） |
| 6-8 | 作業中に `esc` | 中断され、○ か ◆ になる |
| 6-9 | `settings.json` のハッシュをもう一度 | 変わっていない |

最後に `& "$W\real.cmd" stop --forget`。

## 7. 負荷

```powershell
powershell -ExecutionPolicy Bypass -File "$W\sng\tools\stage.ps1" -Count 20      # 次に -Count 60
```

トップ画面を開いたまま 10 秒間の CPU 使用率を、`sng`（画面とサーバー）と `WindowsTerminal` について測る（`Get-Process` の `CPU` の差）。60 体では、演出が自動で止まり（画面下に「休止中」）、カードの中身が読めることも見てもらう。

## 8. 片付けと報告

```powershell
powershell -ExecutionPolicy Bypass -File "$W\sng\tools\stage.ps1" -Stop
& "$W\real.cmd" stop --forget
Get-Process | Where-Object { $_.Path -like "*sng-stage*" -or $_.Path -like "*sng-test*" }   # 何も残らない
```

手順 1 で控えた利用者の `sng` が、そのまま動いていることも確かめる。

`%USERPROFILE%\sng-test\report.md` に次の形でまとめ、利用者に全文を見せる。できなかった項目は「未実施」と理由を書き、推測で OK にしない。

```markdown
# sng Windows 実機テスト結果
## 環境
## 結論（3 行以内。誤送信の件数を必ず書く）
## 結果
| 項目 | 結果 (OK / NG / 未実施) | 実際に起きたこと |
## 不具合（重い順）
- 何が起きたか / 再現手順 / 毎回か時々か / 関係しそうな箇所 (file:line) と、その確からしさ
## 計測（CPU、起動時間、次の相手が出る速さの印象）
## 利用者の感想
```
