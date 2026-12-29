# SINGULARITY (`sng`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans（ユーザー就寝中のため、同一セッションでの直接実装を選択）。

**Goal:** 複数の AI エージェントを常駐サーバーで動かし、サイバーなトップ画面から 1 クリックで各ターミナルに入れる単一バイナリ `sng` を作る。

**Architecture:** 常駐サーバーが PTY と端末エミュレータ（alacritty_terminal）を持ち、行単位のセル差分をクライアントへ送る。クライアントは全ペインの写し（Mirror）を持ち、自前のセルバッファに描いて差分だけ端末へ書く。演出はすべてクライアント側。

**Tech Stack:** Rust 2021 / alacritty_terminal 0.26 / portable-pty 0.9 / crossterm 0.29 / serde + postcard / sysinfo。非同期ランタイムなし（スレッド + mpsc）。

**Spec:** docs/superpowers/specs/2026-12-29-singularity-design.md

## Global Constraints

- 単一バイナリ `sng`。Windows / Linux / macOS。
- 遷移は 0.35 秒以内。遷移中の入力も捨てずに届ける。
- blocked は常に最も目立つ。ターミナル画面の中では演出を一切かけない。
- 最小 60x16 でも壊れない。Truecolor が無ければ 256 色。
- 通信はローカルのみ。Unix ソケットは 0700 ディレクトリ内、TCP は loopback + ランダムトークン。
- ユーザーの Claude 設定ファイルは変更しない。

## Review Focus

1. 起動コマンドが存在しない / 即終了する → カードが `exited` と終了コードを出し、サーバーは落ちない（Task 2 `spawn_missing_command_reports_error`）
2. 画面を小さくする（1x1 まで）→ パニックしない（Task 5 `tiny_sizes_never_panic`）
3. 出力の洪水（`yes`）の最中でも入力が届く（Task 3 `flood_does_not_block_input`）
4. 貼り付けに終端シーケンス `ESC[201~` が混ざる → 取り除いて送る（Task 4 `paste_strips_end_marker`）
5. サーバーが強制終了された後の `sng` → 残骸を片付けて新しく起動する（Task 3 `stale_socket_is_replaced`）

## File Structure

| ファイル | 責務 |
|---|---|
| `src/main.rs`, `src/cli.rs` | 引数解釈、サブコマンド |
| `src/paths.rs`, `src/config.rs` | 置き場所、設定 |
| `src/proto.rs`, `src/transport.rs` | メッセージ型と枠、UDS/TCP |
| `src/layout.rs` | 分割ツリー（両側で共用） |
| `src/hooks.rs` | Claude フックの生成と解釈 |
| `src/server/{mod,pane,snapshot,detect,procs}.rs` | 常駐側 |
| `src/gfx/{color,buffer,pixels,rng}.rs` | セルバッファ、差分出力、半ブロック画素 |
| `src/client/{mod,mirror,keys,termview,dialog,notify,transition}.rs` | 画面と入力 |
| `src/client/top/{mod,hole,flow,cards,hud,rain}.rs` | トップ画面 |
| `tools/capture/` | 開発用: 端末を PNG/MP4 に撮る、偽エージェント |

---

### Task 1: 土台（proto / transport / layout / config）

**Produces:** `proto::{Cell, Color, Attrs, Row, PaneInfo, TabInfo, Status, ClientMsg, ServerMsg, write_msg, read_msg}`、`transport::{Listener, Stream, connect}`、`layout::{Node, Dir, Rect}` の `Node::{rects(area)->Vec<(PaneId,Rect)>, split(target,new,dir), remove(id)->Option<Node>, neighbor(id,area,Direction), borders(area)}`

- [ ] テスト: `msg_roundtrip`（全バリアントを write→read で一致）、`oversized_frame_is_rejected`（16MiB 超はエラー）、`split_tiles_exactly`（分割後の矩形 + 境界が全体を隙間なく覆う）、`remove_collapses_parent`、`tcp_rejects_bad_token`、`config_defaults_when_missing`、`config_reports_bad_toml`
- [ ] 失敗を確認 → 実装 → 成功を確認 → commit

### Task 2: サーバーのペイン（pane / snapshot / detect / procs）

**Consumes:** Task 1 の型。
**Produces:** `Pane::spawn(SpawnSpec, size, notify) -> Result<Pane>`、`Pane::{write, resize, scroll, snapshot()->Snapshot, kill}`、`detect::detect(kind, title, screen:&[String]) -> Option<Status>`、`procs::Scanner::scan(roots)->Vec<ProcInfo{kind,cpu,mem}>`

- [ ] テスト: `echo_appears_in_snapshot`、`wide_chars_keep_columns`（`日本語` が 6 桁）、`spawn_missing_command_reports_error`、`exit_code_is_recorded`、`resize_reflows`、`da_query_is_answered`（ESC[c への応答が PTY に戻る）、`claude_*` / `codex_*` の画面例ごとの working / blocked / idle、`prose_mentioning_prompts_is_not_blocked`
- [ ] 失敗を確認 → 実装 → 成功を確認 → commit

### Task 3: サーバー本体（接続 / 差分送信 / 常駐化 / CLI / フック）

**Produces:** `server::run(opts)`、`client::conn::connect_or_spawn()`、CLI `new / ls / kill / stop / hook`、`hooks::{settings_json(exe)->String, parse(stdin)->Option<HookEvent>}`

- [ ] テスト（実バイナリで e2e）: `spawn_type_and_see_output`、`survives_client_disconnect`、`stale_socket_is_replaced`、`flood_does_not_block_input`（`yes` 実行中に別ペインの往復が 500ms 以内）、`two_clients_see_same_screen`、`kill_removes_pane`、`stop_ends_server_and_children`、`hook_events_update_status`、`claude_args_get_settings_once`（ユーザーが `--settings` を渡していたら足さない）
- [ ] 失敗を確認 → 実装 → 成功を確認 → commit

### Task 4: ターミナル画面（gfx / mirror / keys / termview）

**Produces:** `gfx::Buffer`、`gfx::Painter::present(&Buffer, cursor, out)`、`keys::{encode_key, encode_mouse, encode_paste}`、`termview::TermView::draw`

- [ ] テスト: `diff_only_emits_changes`、`diff_replay_matches_buffer`（出力を alacritty_terminal に流し込み、画面が Buffer と一致）、`wide_overwrite_is_clean`、キー表（矢印の app cursor、Ctrl/Alt 組合せ、Shift+Enter の kitty/legacy、F キー、日本語）、`paste_strips_end_marker`、マウス SGR/X10
- [ ] 失敗を確認 → 実装 → 成功を確認 → commit

### Task 5: トップ画面

**Produces:** `top::Top::{update(dt,&World), draw(&mut Buffer), hit(x,y)->Option<Hit>}`

- [ ] テスト: `tiny_sizes_never_panic`（1x1〜300x100 × 0〜40 体 × 全 fx）、`cards_never_overlap`、`every_agent_is_reachable`（全エージェントに hit 領域かページ送りがある）、`blocked_sorts_and_stands_out`、`frame_budget`（200x50 の更新 + 描画が release で 8ms 以内）
- [ ] 撮影ツールで実画面を PNG/MP4 にして目で確認し、見た目を反復で詰める
- [ ] commit

### Task 6: 遷移 / 起動ダイアログ / 通知 / ヘルプ

- [ ] テスト: `input_during_dive_reaches_pane`、`dive_finishes_within_350ms`、`dialog_spawns_selected_preset`、`dialog_rejects_missing_dir`、`blocked_notifies_once`
- [ ] commit

### Task 7: 実物での確認と配布

- [ ] 実際の `claude`（ローカルの模擬 API、課金なし）と `codex` を中で動かし、検知・フック・表示を確認
- [ ] Linux musl / Windows gnu / macOS（arm64, x86_64）をビルド。Windows は wine でスモークテスト
- [ ] CI（3 OS のテストとリリースビルド）、README（日本語）、デモ動画
- [ ] ブランチ全体のレビューを 1 回受けて修正
