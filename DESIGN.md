---
version: alpha
name: Sumi / home-butler
description: Sumi（暗色）とKinari（明色）に基づく自宅オーケストレーター home-butler の意匠規則。
colors:
  primary: "#9a6a00"
  accent: "#9a6a00"
  accent-subtle: "rgba(154, 106, 0, 0.10)"
  surface: "#faf6ef"
  surface-raised: "#fffdf8"
  on-surface: "#3a2f28"
  muted: "#6f6257"
  border: "#e3d9c9"
  scrim: "rgba(58, 47, 40, 0.4)"
  link: "#14506e"
  danger: "#9c2b1d"
  danger-subtle: "#f9e9e4"
  wash-base: "#f6efe0"
  wash-raised: "#faf4ea"
  hover-1: "rgba(154, 106, 0, 0.10)"
  hover-2: "rgba(154, 106, 0, 0.16)"
typography:
  title:
    fontFamily: system-ui
    fontSize: 17px
    fontWeight: 600
    lineHeight: 1.3
  body:
    fontFamily: system-ui
    fontSize: 16px
    fontWeight: 400
    lineHeight: 1.6
  body-sm:
    fontFamily: system-ui
    fontSize: 14px
    fontWeight: 400
    lineHeight: 1.5
  label:
    fontFamily: system-ui
    fontSize: 15px
    fontWeight: 500
    lineHeight: 1.2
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
    backgroundColor: "{colors.wash-base}"
    textColor: "{colors.on-surface}"
    height: 48px
  sub-header:
    backgroundColor: "{colors.wash-raised}"
    textColor: "{colors.on-surface}"
    height: 40px
  hairline:
    backgroundColor: "{colors.border}"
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
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.surface-raised}"
    typography: "{typography.label}"
    rounded: "{rounded.sm}"
    padding: 8px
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
    backgroundColor: "{colors.surface}"
    textColor: "{colors.on-surface}"
    typography: "{typography.body}"
    rounded: "{rounded.sm}"
    padding: 8px
  modal:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.on-surface}"
    rounded: "{rounded.lg}"
    padding: 16px
---

# home-butler Design System

## 雰囲気と密度

- Sumi（暗色既定）と Kinari（明色）を `localStorage` キー `home-butler:theme` と OS 設定で切り替える。
- 金額・日付・件数・締切時刻はすべて等幅数字（`tabular-nums`）で揃える。
- 日常の取り込みと状況確認（概要）と、監査ログ・再試行（履歴）をタブで分離し、1 本の縦スクロールへ詰め込まない。

## レイアウトと空間予算

- 固定ヘッダーは 1 行 48px 以内に収め、定常ステータス文言や初回説明を常設しない。
- 余白比率は「項目内 4〜8px < 項目間 12px < セクション間 24px」を守る。
- 320px 以上の幅でページ全体の横溢れを起こさず、狭い画面ではカードを 1 列に揃える。

## 操作の 4 階層

- **Primary**（`accent` 塗り）: アクティブなタブ画面につき 1 つまで。
- **Secondary**（通常枠）: 同期トリガーや再試行など補助操作。1 行に同格枠ボタンを 4 個以上並べない。
- **Quiet**（枠なし / アイコンボタン）: テーマ切替・詳細開閉・外部リンク。
- **Destructive**（`danger`）: 取り消せない操作にのみ使用する。

## 境界戦略と状態表示

- 入金不足・連携失敗などの異常は `danger` 色と明示テキスト（「不足」「失敗」など）を併用し、色だけに依存しない。
- 読込・空・正常・進行中・失敗の各状態を明示し、失敗時は再読込または再試行で復帰できるようにする。
- 全入力欄に可視 `<label>`、全操作部品にキーボード到達と 2px `accent` フォーカスリングを持たせる。
