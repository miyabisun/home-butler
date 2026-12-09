---
version: alpha
name: Sumi / Yuki (home-butler)
description: Sumi（暗色・墨）とYuki（明色・雪）に基づく自宅オーケストレーター home-butler の意匠規則。
colors:
  surface: "#131517"
  surface-subtle: "#1a1d20"
  surface-raised: "#22262a"
  surface-sunken: "#0e1012"
  scrim: "rgba(0, 0, 0, 0.6)"
  on-surface: "#eceff2"
  muted: "#97a0aa"
  border-subtle: "#2d3238"
  border-control: "#6d757f"
  hover: "rgba(255, 255, 255, 0.06)"
  active: "rgba(255, 255, 255, 0.11)"
  primary: "#7aa5d8"
  on-primary: "#0d1a29"
  primary-hover: "#92b7e2"
  primary-subtle: "rgba(122, 165, 216, 0.16)"
  link: "#7fb0e5"
  success: "#4ac47c"
  success-subtle: "#152d20"
  on-success: "#0a2114"
  warning: "#e5a93b"
  warning-subtle: "#2d2310"
  on-warning: "#211604"
  danger: "#f26d6d"
  danger-subtle: "#361a1b"
  on-danger: "#290a0a"
typography:
  h1:
    fontFamily: system-ui
    fontSize: 20px
    fontWeight: 600
    lineHeight: 1.3
  h2:
    fontFamily: system-ui
    fontSize: 16px
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: system-ui
    fontSize: 15px
    fontWeight: 400
    lineHeight: 1.6
  label:
    fontFamily: system-ui
    fontSize: 14px
    fontWeight: 500
    lineHeight: 1.3
  body-sm:
    fontFamily: system-ui
    fontSize: 13px
    fontWeight: 400
    lineHeight: 1.5
  caption:
    fontFamily: system-ui
    fontSize: 12px
    fontWeight: 400
    lineHeight: 1.4
rounded:
  sm: 6px
  md: 8px
  lg: 12px
  full: 9999px
spacing:
  sp-1: 4px
  sp-2: 8px
  sp-3: 12px
  sp-4: 16px
  sp-5: 24px
components:
  app-header:
    backgroundColor: "{colors.surface-subtle}"
    textColor: "{colors.on-surface}"
    typography: "{typography.h2}"
    height: 48px
  sub-header:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.on-surface}"
    typography: "{typography.label}"
    height: 40px
  hairline:
    backgroundColor: "{colors.border-subtle}"
    height: 1px
  control-border:
    backgroundColor: "{colors.border-control}"
    height: 1px
  card:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.on-surface}"
    rounded: "{rounded.md}"
    padding: 12px
  button:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.on-surface}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    padding: 8px
  button-hover:
    backgroundColor: "{colors.hover}"
  button-active:
    backgroundColor: "{colors.active}"
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    padding: 8px
  button-primary-hover:
    backgroundColor: "{colors.primary-hover}"
    textColor: "{colors.on-primary}"
  button-quiet:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.muted}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    padding: 8px
  button-danger:
    backgroundColor: "{colors.danger-subtle}"
    textColor: "{colors.danger}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    padding: 8px
  icon-button:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.on-surface}"
    rounded: "{rounded.sm}"
    size: 36px
  input:
    backgroundColor: "{colors.surface-sunken}"
    textColor: "{colors.on-surface}"
    typography: "{typography.body}"
    rounded: "{rounded.sm}"
    padding: 8px
  modal:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.on-surface}"
    rounded: "{rounded.lg}"
    padding: 16px
  modal-scrim:
    backgroundColor: "{colors.scrim}"
  success-banner:
    backgroundColor: "{colors.success-subtle}"
    textColor: "{colors.success}"
    typography: "{typography.body-sm}"
    rounded: "{rounded.sm}"
    padding: 8px
  warning-banner:
    backgroundColor: "{colors.warning-subtle}"
    textColor: "{colors.warning}"
    typography: "{typography.body-sm}"
    rounded: "{rounded.sm}"
    padding: 8px
  error-banner:
    backgroundColor: "{colors.danger-subtle}"
    textColor: "{colors.danger}"
    typography: "{typography.body-sm}"
    rounded: "{rounded.sm}"
    padding: 8px
  badge:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.muted}"
    typography: "{typography.caption}"
    rounded: "{rounded.full}"
    padding: 4px
  badge-primary:
    backgroundColor: "{colors.primary-subtle}"
    rounded: "{rounded.full}"
    padding: 4px
  link:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.link}"
---

# home-butler Design System

## 雰囲気と密度

- 純ニュートラル墨の **Sumi（暗色・既定）** と純ニュートラル雪の **Yuki（明色）** を、`localStorage` キー `home-butler:theme` と OS 設定で切り替える。
- 金額・日付・件数・締切時刻はすべて等幅数字（`tabular-nums`）で揃える。
- 日常の取り込み・ブリーフィング確認と ToDo 完了（概要）と、監査ログ・再試行（履歴）をタブで分離し、1 本の縦スクロールへ詰め込まない。

## カラートークン

| 層 | トークン | Sumi（暗色・既定） | Yuki（明色） | 用途 |
|---|---|---|---|---|
| 面 | `surface` | `#131517` | `#f6f7f8` | ページの基準面、サブヘッダー |
| 面 | `surface-subtle` | `#1a1d20` | `#edeff2` | アプリヘッダー、控えめな帯 |
| 面 | `surface-raised` | `#22262a` | `#ffffff` | カード、モーダル、副ボタン |
| 面 | `surface-sunken` | `#0e1012` | `#f0f2f4` | 入力欄、ドロップ領域、アクション行 |
| 面 | `scrim` | `rgba(0, 0, 0, 0.6)` | `rgba(28, 32, 36, 0.4)` | モーダル背面の遮蔽幕 |
| 文字 | `on-surface` | `#eceff2` | `#1c2024` | 主本文、見出し、操作ラベル、アイコン |
| 文字 | `muted` | `#97a0aa` | `#586069` | 補足メタ、注記、補助ボタン文字 |
| 境界 | `border-subtle` | `#2d3238` | `#dcdfe4` | 区切り線、ヘッダー下線、カード外枠 |
| 境界 | `border-control` | `#6d757f` | `#818891` | ボタン・入力欄・セレクト等の操作部品枠（3.0:1 以上） |
| 操作 | `hover` | `rgba(255, 255, 255, 0.06)` | `rgba(28, 32, 36, 0.06)` | 無彩色のホバー重ね色 |
| 操作 | `active` | `rgba(255, 255, 255, 0.11)` | `rgba(28, 32, 36, 0.11)` | 無彩色の押下重ね色 |
| 主色 | `primary` | `#7aa5d8` | `#2c4e78` | 主操作塗り、フォーカス枠、選択タブ下線 |
| 主色 | `on-primary` | `#0d1a29` | `#ffffff` | `primary` / `primary-hover` 上の文字・アイコン |
| 主色 | `primary-hover` | `#92b7e2` | `#213d60` | 主操作のホバー塗り |
| 主色 | `primary-subtle` | `rgba(122, 165, 216, 0.16)` | `rgba(44, 78, 120, 0.10)` | 小さな選択・分類表示の淡い面 |
| 主色 | `link` | `#7fb0e5` | `#1d5a9e` | 本文中リンク |
| 意味色 | `success` / `success-subtle` / `on-success` | `#4ac47c` / `#152d20` / `#0a2114` | `#176d3b` / `#e7f5ec` / `#ffffff` | 成功・完了通知 |
| 意味色 | `warning` / `warning-subtle` / `on-warning` | `#e5a93b` / `#2d2310` / `#211604` | `#8f5900` / `#fdf2d8` / `#ffffff` | 注意・警告（黄・琥珀専用） |
| 意味色 | `danger` / `danger-subtle` / `on-danger` | `#f26d6d` / `#361a1b` / `#290a0a` | `#b42921` / `#fbeae8` / `#ffffff` | 不足・失敗・破壊操作 |

- 黄・琥珀系は `warning` 専用とし、`primary` や通常操作のホバーには使わない。
- 塗りボタンの文字は必ず対応する `on-*` トークンを使い、ホバーは `primary-hover` または無彩色 `hover` / `active` 重ね色で表現する。

## レイアウトと空間予算

- 固定ヘッダーは 1 行 48px 以内に収め、定常ステータス文言や初回説明を常設しない。
- 余白比率は「項目内 4〜8px < 項目間 12px < セクション間 24px」を守る。
- 320px 以上の幅でページ全体の横溢れを起こさず、狭い画面ではカードを 1 列に揃え、一覧各行で横並びと縦積みが混在しない構造にする。

## 操作の 4 階層

- **Primary**（`primary` 塗り・`on-primary` 文字）: アクティブなタブ画面につき最大 1 つ。
- **Secondary**（`surface-raised` 背景・`1px border-control` 枠）: 同期トリガー・ToDo 完了・再試行などの副操作。1 行に同格枠ボタンを 4 個以上並べず、一覧各行の常設ボタンは 1〜2 個に絞る。
- **Quiet**（枠なし / アイコンボタン）: テーマ切替・ショートカットヘルプ・詳細開閉・外部リンク。
- **Destructive**（`danger-subtle` 背景・`1px danger` 枠・`danger` 文字）: 取り消せない操作にのみ使用する。

## 境界戦略と状態表示

- 入金不足・連携失敗などの異常は `danger`、要確認や一部失敗・催促は `warning`、完了通知は `success` を明示テキストと併用し、色だけに依存しない。
- 読込・空・正常・進行中・失敗の各状態を明示し、失敗時は再読込または再試行で復帰できるようにする。無効ボタンは不透明度だけに頼らず破線 `border-control` と禁止カーソルを併用する。
- 全入力欄に可視 `<label>`、全操作部品にキーボード到達と 2px `primary` フォーカスリングを持たせる。
