# Saihai（采配）

<img src="assets/AppIcon.svg" width="96" alt="">

> **In English:** Saihai is a macOS app with one resident agent per Git repository. You talk to that agent; it plans, and the app runs Claude Code and Codex on the resulting tasks, each in its own git worktree, and opens the pull requests. Everything that needs a person (permissions, questions, plans, stubborn CI failures) lands in one Inbox. Saihai drives the CLIs you have already installed and signed in to. Install it with the one-line command under [インストール](#インストール). The rest of this page is in Japanese; the app itself is in English.

リポジトリごとに1体の「メインエージェント」が常駐する、macOS 用のデスクトップアプリです。メインエージェントに頼むと、計画を立て、Claude Code や Codex にタスクを割り振り、プルリクエストにまで仕上げます。エージェントの様子を1つずつ見て回る必要はありません。人の判断が要ることだけが Inbox に集まります。

![チャンネルの画面。依頼から計画ができ、3つのタスクが並列で進み、終わった仕事の報告が届いている](assets/screenshots/channel.png)

![Agents の画面。チャンネルごとのメインエージェントと、その下で動くタスクの一覧](assets/screenshots/agents.png)

個人が開発している初期のバージョンです。Anthropic、OpenAI、GitHub とは関係のない非公式のアプリです。

## 必要なもの

- macOS 12 以降（Apple シリコン、Intel）
- git
- Node.js 22 以降と npm
- 次のどちらか、または両方。先にターミナルで起動して、サインインを済ませておきます
  - Claude Code 2.1.327 以降（`claude`）
  - Codex 0.166.0 以降（`codex`）
- GitHub と連携する場合は [GitHub CLI](https://cli.github.com/)

GitHub へのサインインは、ターミナルで一度だけ行います。2行目は、`git push` にも同じサインインを使うための設定です。SSH で push しているなら要りません。

```sh
gh auth login
gh auth setup-git
```

`GH_TOKEN` か `GITHUB_TOKEN` があれば、`gh` より優先して使います。ただし、Finder や Dock から開いたアプリにはシェルの環境変数が渡りません。普段は `gh auth login` を使ってください。

## インストール

```sh
curl -fsSL https://raw.githubusercontent.com/tarabakz25/saihai/main/scripts/install.sh | sh
```

最新のリリースをダウンロードし、チェックサムを確かめて `/Applications` に入れます。書き込めない場合は `~/Applications` に入れます。実行する前に[スクリプトの中身](scripts/install.sh)を読めます。

| 環境変数 | 働き |
| --- | --- |
| `SAIHAI_VERSION` | 入れるバージョン（例: `0.1.0`） |
| `SAIHAI_INSTALL_DIR` | 入れるフォルダ |

環境変数は `sh` の側に付けます。

```sh
curl -fsSL https://raw.githubusercontent.com/tarabakz25/saihai/main/scripts/install.sh | SAIHAI_VERSION=0.1.0 sh
```

### dmg や zip から入れる場合

**Saihai は Apple の公証（notarization）を受けていません。** Apple の開発者証明書がなく、署名は開発元を証明しないアドホック署名です。そのため、入れ方によって最初の起動が変わります。

- **ブラウザで dmg や zip をダウンロードした場合**: 最初の起動を macOS が止めます。一度開こうとしてから、「システム設定」→「プライバシーとセキュリティ」で「このまま開く」を選びます。
- **上のスクリプトで入れた場合**: `curl` で取ったファイルにはダウンロードの印が付かないので、この確認は出ません。安全が確かめられたわけではなく、macOS の確認を通っていないだけです。

どちらの場合も、Apple はこのアプリを検査していません。配布ファイルがこのリポジトリの GitHub Actions で作られたことは、次のコマンドで確かめられます。

```sh
gh attestation verify Saihai-0.1.0-macos-universal.zip --repo tarabakz25/saihai
```

## はじめかた

1. Saihai を開き、サイドバーの「Add channel」でリポジトリを選びます。手元のフォルダか、`owner/name` の形の GitHub リポジトリを指定します。後者は Saihai が clone します。
2. チャンネルに、してほしいことを書きます。`#` を打つと issue やプルリクエストを選んで添えられます。クリップのアイコンからは、手元のファイルも添えられます。画像は、貼り付け（⌘V）やドラッグ＆ドロップでも添えられ、縮小画像を押すと大きく見られます。文の途中に貼った画像とリンクは、その場所にアイコンと名前の札で入ります。文の先頭で `/` を打つと、そのエージェントのスキルと、`/compact` などのコマンドを選べます。`/plan` に続けて書くと、1タスクの依頼でも先に計画を見せます。右側のモデル名からは、Claude Code と Codex のモデル、effort、コーディングエージェントの権限を選べます。よく使うモデルは、星を付けておくと最初に並びます。その隣の円は、会話がコンテキストをどれだけ使ったかを示します。押すと、契約の利用上限をどこまで使ったかと、リセットの時刻も見られます。マイクのアイコンからは、音声で入力できます。Markdown は、書いているそばから見出し、太字、コードなどの見た目が付きます。初めてエージェントを動かすときは、接続用の部品を npm から取るので少し待ちます。
3. 1タスクで済む依頼はすぐに始まります。2タスク以上になると計画が Inbox に届くので、承認するか、直してほしい点を返します。
4. サイドバーのタスク名を押すと、そのスレッドの作業の様子を見たり、担当エージェントに直接指示したりできます。途中で判断が要ることは Inbox に届きます。Saihai が前面にないときは、macOS の通知でも知らせます。
5. 変更ができるとプルリクエストが開きます。プルリクエストの画面では、説明、やり取り、差分、CI の結果と、レビュワーそれぞれの判断を確かめられます。レビュワーとラベルの変更、コメント、マージもここでできます。

| キー | 動作 |
| --- | --- |
| ⌘K | コマンドパレット |
| ⌘N / ⌘I | 新しい依頼 / 新しい issue |
| ⌘1〜⌘5 | Inbox、Reviews、Agents、Issues、Pull Requests |
| ⌘[ | 前の画面に戻る |
| ⌘B / ⌥⌘B | サイドバー / 右側の詳細パネルの開閉 |
| F | 絞り込み（issue とプルリクエストの一覧） |
| E | 既読にして次へ（Inbox の Updates と GitHub） |
| ⌘R | GitHub と今すぐ同期 |

ウィンドウを閉じても（⌘W）、エージェントは動き続けます。終了すると（⌘Q）止まり、次に開いたときに続きから再開します。

## しくみ

- **チャンネル**は1つのリポジトリです。メインエージェントが1体だけいて、人の話し相手になります。
- **タスク**は1体のエージェントが担当します。書き換えを伴うタスクは、専用の git worktree とブランチ（`saihai/…`）で進みます。同じファイルを触るタスクは順番に実行します。同時に動くのは、最初の設定では1チャンネル3体までです。
- **結果**はアプリが受け取り、コミット、push、プルリクエストの作成まで行います。元の issue には `Closes #番号` を付けます。メインエージェントは全体を1つの報告にまとめます。
- **CI が失敗**すると、担当エージェントが2回まで直します。それでも通らなければ Inbox に届きます。
- **プルリクエストへのコメント**のうち、オーナー、組織のメンバー、コラボレーターが書いたものは、担当エージェントに自動で渡して対応させます。
- **GitHub の情報**は手元に複製して表示します。表示中のリポジトリは約1分、それ以外は約5分、作業中のプルリクエストは約30秒の間隔で更新します。
- **GitHub の通知とレビュー依頼**は、チャンネルにしていないリポジトリの分も約1分ごとに読み、Inbox と Reviews に出します。Inbox で通知を開くと、GitHub でも既読になります。

GitHub にないリポジトリも使えます。その場合はプルリクエストの代わりに、手元のブランチへマージします。

エージェントとの接続には [ACP](https://agentclientprotocol.com/)（Agent Client Protocol）を使い、`claude` と `codex` は手元に入っているものを動かします。

## 権限

| | できること | 人に聞くこと |
| --- | --- | --- |
| メインエージェント | リポジトリを読む、タスクを作る、報告する | なし。ファイルの変更などの要求は自動で断る |
| 書き換えるタスク | 自分の worktree のファイルを変更する。コマンドを実行する | 下の表のとおり |
| 調査だけのタスク | 読む。コマンドを実行する | 下の表のとおり。編集ツールの利用は自動で断る |

タスクのエージェントがどこまで確認なしで進めるかは、チャンネルの設定の「What coding agents may do」で選びます。変更は、次に起動するエージェントから効きます。

| 設定 | 動き | Claude Code / Codex のモード |
| --- | --- | --- |
| Auto（最初の設定） | 自分で進める。操作の安全は Claude Code や Codex 自身が確かめ、止めたものだけが Inbox に届く | `auto` / `agent` |
| Bypass | 確認なしで何でも実行する。worktree の外にも、ネットワークにも届く | `bypassPermissions` / `agent-full-access` |
| Ask me | ファイルの変更以外は、エージェントが許可を求めるたびに Inbox で答える | `acceptEdits` / `workspace-write` |

- 契約やモデル、設定の都合で Auto や Bypass を使えないときは、Ask me と同じ動きになります。
- 調査だけのタスクは、Codex では設定にかかわらず読み取り専用で動きます。Claude Code では編集ツールを渡しませんが、Auto と Bypass ではコマンドを通じてファイルを変えられます。
- **Bypass は、中身を信頼できるリポジトリだけで使ってください。** issue やコメント、依存パッケージに紛れた指示にエージェントが従っても、止めるものがありません。

- コマンドの許可は、その1回だけか、そのタスクの間だけかを選べます。後者は「同じプログラムと同じ最初の引数」（例: `cargo add`）の範囲で効きます。
- **承認とマージは人だけが行います。** Saihai はエージェントにそのための機能を渡しません。ただし、コマンドを自由に実行できる設定では、エージェントが `gh` などを使ってマージすることまでは防げません。Saihai でマージすると、自分以外が作ったプルリクエストには、あなたの GitHub アカウントで承認も付きます。
- 仕上がったタスクのコミット、push、プルリクエストの作成は、最初の設定ではアプリが確認なしで行います。
- **worktree は作業場所を分けるもので、安全のための隔離ではありません。** コマンドは、あなたの権限で動きます。何を確認なしで実行するかは Claude Code や Codex の設定（以前に許可したコマンドなど）にもよるので、信頼できないリポジトリには使わないでください。
- issue やコメントは、指示ではなく資料だと明示してエージェントに渡します。それでも、文面でエージェントを誘導しようとする攻撃を完全には防げません。

## アカウントと利用条件

Saihai は Claude や Codex のログインを扱いません。サインインの画面も持たず、認証情報を読んだり保存したりもしません。あなたが自分で入れてサインインした `claude` と `codex` を動かすだけです。

利用量はそれぞれの契約から消費され、複数のエージェントを同時に動かすと速く減ります。Anthropic、OpenAI、GitHub それぞれの利用規約を確認し、守って使ってください。

## 保存されるもの

すべて `~/Library/Application Support/saihai` に入ります。環境変数 `SAIHAI_HOME` で場所を変えられます。

| 場所 | 中身 |
| --- | --- |
| `saihai.db` | チャンネル、タスク、会話の記録、設定、GitHub の issue、プルリクエスト、通知の複製（SQLite） |
| `worktrees/` | タスクごとの作業ツリー。マージか破棄をすると消える |
| `repos/` | Saihai が clone したリポジトリ |
| `images/` | メッセージに添えた画像の控え。エージェントもここから読む。チャンネルを削除すると消える |
| `avatars/` | GitHub から取ったユーザーアイコン |
| `adapters/` | npm から取った接続用の部品 |

- 暗号化はしていません。非公開リポジトリの issue や差分も、そのまま入ります。
- GitHub のトークンはメモリの中だけで使い、保存しません。
- 会話は、Claude Code と Codex もそれぞれの場所に記録します。
- 音声入力は macOS の音声認識を使います。音声は Mac の中で文字にし、保存も送信もしません。初めて使うときに、マイクと音声認識の許可を macOS が求めます。
- アプリが自分で通信する先は GitHub です。接続用の部品は、最初に npm から取ります。エージェントに渡した内容は、それぞれの提供元に送られます。

## 更新

Saihai を終了してから、インストールと同じコマンドをもう一度実行します。新しい版を隣に用意してから入れ替えるので、途中で失敗しても元の版が残ります。データはそのままです。

自動更新はありません。変更点は [CHANGELOG.md](CHANGELOG.md) にあります。

## アンインストール

Saihai を終了し、`Saihai.app` をゴミ箱に入れます。データは残るので、入れ直せば続きから使えます。

データも消す場合は、**先に、残したい作業がないかを確かめてください。** `worktrees/` にはコミットしていない変更が、`repos/` には push していないブランチが残っていることがあります。確かめたら、フォルダを開いてゴミ箱に入れます。ゴミ箱を空にするまでは戻せます。

```sh
open "$HOME/Library/Application Support"   # 中の saihai フォルダをゴミ箱へ
```

自分で指定したリポジトリには、`saihai/` で始まるブランチと worktree の登録が残ります。登録は、リポジトリの中で次のコマンドを実行すると消えます。

```sh
git worktree prune
git branch --list 'saihai/*'   # 残っているブランチの確認
```

## 制限

- macOS だけに対応します。
- エージェントは Claude Code と Codex、issue 管理は GitHub（github.com）だけです。
- 1人で使うためのアプリです。チームでの共有や、別の端末との同期はできません。
- エージェントが動くのは、Saihai が起動していて Mac がスリープしていない間だけです。
- GitHub の通知は、過去14日分、200件までを表示します。
- 音声入力は `Saihai.app` から開いたときだけ使えます。言語は macOS の設定に従います。
- worktree ごとにポート番号を割り当てますが、データベースなど、ほかの資源の取り合いは防げません。
- 更新のたびに署名が変わるため、書類フォルダなどへのアクセス許可を macOS がもう一度求めることがあります。

## ソースからのビルド

Xcode のコマンドラインツールと [rustup](https://rustup.rs/) が必要です。Rust は、`rust-toolchain.toml` にあるバージョンを rustup が自動で用意します。Metal のツールチェーンは要りません。

```sh
git clone https://github.com/tarabakz25/saihai.git
cd saihai
cargo build --release
scripts/bundle.sh target/release/saihai
open dist/Saihai.app
```

変更したら、CI と同じ確認をします。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
scripts/test-install.sh   # アプリの組み立てとインストールの確認
```

画面は `crates/app`、画面に依存しない本体は `crates/core` にあります。アイコンは `assets/AppIcon.svg` と、16ピクセル用の `assets/AppIcon-16.svg` を直し、`scripts/icon.sh` で作り直します。

## リリースの手順

1. 変更を [CHANGELOG.md](CHANGELOG.md) の `Unreleased` に書きます。
2. `scripts/release.sh 0.2.0` を実行します。`Cargo.toml` と `Cargo.lock` のバージョンが上がり、`Unreleased` がそのバージョンの節になります。
3. 差分を確かめてコミットし、`main` に push して CI を待ちます。
4. `git tag v0.2.0 && git push origin v0.2.0` を実行します。

タグを push すると、GitHub Actions が両方の CPU 向けにビルドし、zip、dmg、`SHA256SUMS` を付けたリリースを公開します。タグと `Cargo.toml` のバージョンが違うか、CHANGELOG にその節がなければ、ビルドの前に止まります。`0.2.0-beta.1` のような番号はプレリリースになり、インストールスクリプトは `SAIHAI_VERSION` で指定したときだけ入れます。

公開したリリースは、すでに誰かが入れているかもしれません。誤りがあれば、同じタグを作り直さず、次のバージョンを出してください。

## ライセンス

[MIT](LICENSE)。同梱するフォントの Inter と JetBrains Mono は、SIL Open Font License 1.1 です。同期ボタンのアイコンは Google の Material Symbols（Apache License 2.0）です。Rust のライブラリのライセンスは、アプリの `Contents/Resources/Licenses/Third-party.txt` にあります。

Claude のロゴは Anthropic の、Codex のロゴは OpenAI の商標です。どのエージェントが動いているかを示すために、各社が配布しているロゴをそのまま使っています。MIT ライセンスの対象ではありません。
