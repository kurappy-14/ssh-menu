# ssh-menu

[![CI](https://github.com/kurappy-14/ssh-menu/actions/workflows/ci.yml/badge.svg)](https://github.com/kurappy-14/ssh-menu/actions/workflows/ci.yml)

`~/.ssh/config` の `Host` エイリアスを端末内で検索・選択し、システムの OpenSSH で接続するコマンドです。選択プロファイルの `User` / `Destination` と設定内容も確認できます。
接続処理は `ssh` に任せるため、認証、SSH エージェント、`ProxyJump`、パスワード入力などは通常の `ssh` と同じように動作します。

## 特徴

- **その場で絞り込み** — 文字を入力するたびに候補を検索。大文字・小文字を区別せず、スペース区切りの複数キーワードに対応
- **設定をそのまま利用** — `Include` を展開して候補を抽出。`Host` の複数エイリアスやワイルドカードの除外にも対応
- **接続先を一覧表示** — 解決した `User` と `Destination` を表示し、狭い端末では `user@destination` に切り替え
- **プロファイル詳細** — `F2` で実効値と設定元の `Host` ブロックを表示
- **接続は OpenSSH に一任** — シェルを介さず `ssh [-F <path>] <host>` を起動し、ssh の終了コードをそのまま引き継ぐ
- **端末を壊さない** — 接続前にメニューを閉じて端末を通常状態に戻す。`Ctrl+C` やエラー時も復元
- **Linux / Windows** — crossterm によるクロスプラットフォームな TUI

## 動作環境

- Linux / Windows
- ビルド: Rust 1.74 以降
- 実行: OpenSSH の `ssh` が `PATH` に含まれていること
  - Windows では「設定 > アプリ > オプション機能」から OpenSSH クライアントを有効にするか、Git for Windows 同梱の `ssh` を利用してください

## インストール

### リリース版のバイナリ

[GitHub Releases](https://github.com/kurappy-14/ssh-menu/releases) で Linux / Windows 向けのビルド済みバイナリを配布しています。

| OS | ファイル |
| --- | --- |
| Linux (x86_64, 静的リンク) | `ssh-menu-v0.2.1-x86_64-unknown-linux-musl.tar.gz` |
| Windows (x86_64) | `ssh-menu-v0.2.1-x86_64-pc-windows-msvc.zip` |

Linux:

```sh
tar -xzf ssh-menu-v0.2.1-x86_64-unknown-linux-musl.tar.gz
sudo install -m 755 ssh-menu /usr/local/bin/
```

Windows: zip を展開し、`ssh-menu.exe` を `PATH` の通ったフォルダに置いてください。
`SHA256SUMS` はリリースに同梱されています。

### Cargo から

```sh
# このリポジトリから
cargo install --path .

# GitHub から直接
cargo install --git https://github.com/kurappy-14/ssh-menu.git
```

`cargo build --release` でビルドする場合は `target/release/ssh-menu` を使用してください。
アンインストールは `cargo uninstall ssh-menu` です。

## 使い方

```sh
ssh-menu                          # ~/.ssh/config から選んで接続
ssh-menu -F ~/.ssh/config.local   # 別の設定ファイルを使用
ssh-menu --list                   # エイリアス一覧を表示するだけ
```

引数なしで起動すると、エイリアスの一覧と検索欄が表示されます。
文字を入力するたびに候補が絞り込まれ、`Enter` で選択中のホストに接続します。

```
 ssh-menu 0.2.1
 Search: st
 3/8 hosts

  HOST         USER     DESTINATION
 > staging      alice    192.0.2.10:2222
   staging-db   alice    192.0.2.11
   test-server  deploy   test.example.com

 Up/Down move  Enter connect  F2 profile  Esc clear/exit  Ctrl+U clear
```

（実際の画面では選択行が反転表示されます。）

### 操作キー

| キー | 動作 |
| --- | --- |
| `↑` / `↓` | 選択位置を移動（上下端でループ） |
| 文字入力 | 検索文字列に追加し、その場で絞り込む |
| `Backspace` | 検索文字列の末尾1文字を削除 |
| `Ctrl+U` | 検索文字列をすべて消去 |
| `Enter` | 選択中のホストに接続 |
| `F2` | 選択中プロファイルの詳細を表示 |
| `Esc` | 検索文字列があればクリアし、空のときは接続せずに終了 |
| `Ctrl+C` | 終了コード 130 で終了 |

### 検索

- 大文字・小文字を区別しません。
- スペース区切りのキーワードがすべて含まれる候補を表示します（順不同）。
  例: `prod web` は `prod-web-01` に一致します。
- 検索文字列が空のときは全件を表示します。
- 絞り込み後の件数と全件数を表示します（例: `3/8 hosts`）。
- 絞り込みのたびに先頭の候補を選択します。候補が1件でも自動接続はしません。
- 候補が0件のときは `No matching hosts` と表示し、`Enter` を無視します。

### プロファイル詳細

一覧で `F2` を押すと、選択中のプロファイルの実効 `User`、`HostName`、`Port`、`IdentityFile` と、その値の設定元（ファイル名・行番号）を表示します。`HostName (config)` は設定値の大文字・小文字を保ち、`HostName (ssh)` は OpenSSH が扱う小文字表記を並べて表示します。`Port` が不正な場合は `ERROR` と元の値・設定元を表示し、既定値 `22` と誤認させないよう一覧の `Destination` にも `INVALID PORT` と表示します。
該当する `Host` ブロックの原文も確認できます。`Esc` または `F2` で一覧に戻り、`Enter` で接続します。詳細が画面に収まらないときは `↑` / `↓` または `PageUp` / `PageDown` でスクロールできます。

一覧は通常 `Host`、`User`、`Destination` の列で表示します。端末幅が狭い場合は `Host` と `user@destination` の形式に切り替えます。
`Destination` は `HostName`（未指定ならエイリアス）に `Port`（22以外ならポート番号）を組み合わせた表示です。

### オプション

| オプション | 説明 |
| --- | --- |
| `-F <path>` | 指定した設定ファイルを読み、接続時にも `ssh -F <path>` として同じパスを渡す |
| `--list` | メニューを開かず接続もせず、検索前の全候補を表示順に1行1件で出力 |
| `-h`, `--help` | 使い方、オプション、操作キーを表示して終了（設定ファイルは読まない） |
| `-v`, `--version` | `ssh-menu 0.2.1` を表示して終了（設定ファイルは読まない） |

## 設定ファイルの例

```sshconfig
Host dev
    HostName dev.example.com
    User alice

Host staging staging-db
    HostName 192.0.2.10

Include ~/.ssh/conf.d/*.conf
```

この場合、`dev`、`staging`、`staging-db` と `~/.ssh/conf.d/*.conf` に書かれた具体的なエイリアスが候補になります。

## 設定ファイルの解釈

- 既定のパスは `~/.ssh/config` です。
- `Include` はその記述位置で展開し、展開後の登場順を維持します。複数指定、ネスト、ワイルドカード、辞書順展開に対応します。
- `Include` の相対パスは `-F` を使った場合も `~/.ssh/` を基準にします。一致するファイルがない `Include` は無視し、循環参照はエラーにします。
- `Include` を `Host` や `Match` ブロックの中に書いた場合は条件付き展開です。参照先の `Host` ブロックは、`Include` を書いたブロックが適用されるときだけ有効になります。`Include` の後に続く行は、参照先の最後のブロックではなく `Include` を書いたブロックに属します。
- `Host` 行に複数のエイリアスがある場合は左から順に個別の候補にします。
- `*` または `?` を含む名前と `!` で始まる名前は候補から除外し、同じ行の具体的な名前は残します。
- 展開後の候補全体で同じ名前は最初の1件だけを残します（大文字・小文字は区別）。
- `Host` 条件はエイリアスに対してパターン評価します（大文字・小文字を区別）。`Match` 条件は評価せず、`Match exec` を実行することはありません。詳細画面の値は実際に ssh が適用する値と異なる場合があります。
- `User`、`HostName`、`Port` はファイル中の登場順で最初の値を採用します（`Include` 展開後も同じ順序）。
- `HostName` の設定値は元の大文字・小文字のまま表示し、OpenSSH が扱う小文字表記も詳細画面に併記します。不正な `Port` は既定値に置き換えず、エラーとして表示します（OpenSSH と同様に接続時も設定エラーになります）。
- ディレクティブの大小文字、コメント、空行、UTF-8 BOM の有無、LF / CRLF に対応します。コメントは `#` が引数の先頭にある場合だけなので、`web#1` のような `#` は値の一部として扱います。

## 終了コード

| コード | 意味 |
| --- | --- |
| 0 | 正常終了、`Esc` による取消（検索が空のとき）、`--list` / ヘルプ / バージョン表示 |
| 1 | 設定ファイルの欠落・読み込み失敗、候補なしでのメニュー起動、端末初期化失敗、非対話環境でのメニュー起動 |
| 2 | 引数エラー |
| 127 | `ssh` が見つからない |
| 130 | メニューでの `Ctrl+C` |
| その他 | `ssh` の終了コードをそのまま引き継ぐ |

`--list` で候補が0件の場合は、何も出力せず終了コード 0 で終了します。
メニューを閉じて端末を通常状態に戻してから `ssh` を起動し、`ssh` 終了後はメニューに戻らずその終了コードで終了します。

## 既知の制限

- `Match` 条件は評価しません。詳細に表示する値は静的解析結果であり、`Match` 条件などの影響により実際に ssh が適用する値と異なる場合があります。
- メニューの表示には対話端末（TTY）が必要です。パイプや CI 環境ではメニューを起動できません（終了コード 1）。
- 接続時に追加の ssh オプションは指定できません（`-F` のみ対応）。

## 開発

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

GitHub Actions で Linux / Windows の clippy・テスト・リリースビルドを実行します（整形チェックは Linux のみ）。

主な構成:

- `src/cli.rs` — 引数解析とヘルプ
- `src/config.rs` — `Include` 展開、`Host` パターン評価、プロファイル設定の静的解決
- `src/menu.rs` — 検索・選択・描画（crossterm）
- `src/ssh.rs` — `ssh` の起動と終了コードの引き継ぎ
- `tests/cli.rs` — コマンドラインの統合テスト
- `docs/requirements/ssh-menu.json` — 実装要件

## ライセンス

MIT License. 詳細は [LICENSE](LICENSE) を参照してください。
