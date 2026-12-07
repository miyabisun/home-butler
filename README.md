# home-butler

`shoebox`（書類保管）・`todo-list`（行動管理）・`money-ledger`（資金繰り・家計台帳）を束ねる自宅向けオーケストレーターです。

## 主な機能

- **統合ファイル取り込み（`POST /api/ingest/file` & Web ドロップ UI）**
  - **Moneytree CSV / `.xlsx`**: `money-ledger` の `/api/import/moneytree` へ転送し、成功直後に `todo-list` の催促 ToDo（`external_key = "home-butler:moneytree-sync"`）を自動完了、続けて口座不足ランウェイ同期を即時実行します。
  - **MoneyForward CSV**: `money-ledger` の `/api/import/moneyforward` へ転送します。
  - **PDF 書類**: `shoebox` の `/api/documents` へ転送し、支払依頼（`payment_request`）や口座振替通知（`auto_debit`）を `todo-list` / `money-ledger` へ自動連携します。
- **適時 Moneytree 突合催促（`POST /api/reconcile/check` + 1 時間ごとの定期巡回）**
  - 最終突合から `MONEYTREE_SYNC_INTERVAL_DAYS`（既定 14 日）以上経過、または `PRE_DEBIT_SYNC_DAYS`（既定 5 日）以内の引落予定に対して未突合・残高要確認フラグがあるときのみ `home-butler:moneytree-sync` を発行・最新化します。
- **書面ポーリングと口座不足→入金 ToDo 自動同期**
  - `shoebox` の更新カーソルを SQLite に永続化して冪等に振り分けます。
  - `money-ledger` の `GET /api/runway` で不足口座があれば入金 ToDo を自動作成・金額更新し、解消時に自動完了します。
- **証券時価の日次更新・Android 通知受信口・監査ログと再試行・`/mcp`**
  - 全流入と下流アクションを SQLite（WAL・`0600` 権限）へ記録し、一部失敗時は未完了アクションのみを冪等に再試行できます。

## 環境変数

| 変数 | 既定値 | 説明 |
| --- | --- | --- |
| `PORT` | `3000` | HTTP 待受ポート |
| `DB_PATH` | `home-butler.db` | SQLite データベースパス |
| `SHOEBOX_URL` | （未設定） | `shoebox` ベース URL |
| `TODO_LIST_URL` | （未設定） | `todo-list` ベース URL |
| `MONEY_LEDGER_URL` | （未設定） | `money-ledger` ベース URL |
| `MONEYTREE_SYNC_INTERVAL_DAYS` | `14` | 突合催促の間隔（日） |
| `PRE_DEBIT_SYNC_DAYS` | `5` | 引落前突合チェックの先読み日数 |

## 起動方法

```bash
cd client && npm ci && npm run build
cd ..
SHOEBOX_URL=http://127.0.0.1:5001 \
TODO_LIST_URL=http://127.0.0.1:5009 \
MONEY_LEDGER_URL=http://127.0.0.1:5014 \
cargo run
```
