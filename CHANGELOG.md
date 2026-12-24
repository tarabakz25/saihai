# Changelog

このファイルには、利用者に関係する変更を記録します。書き方は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/)、番号の付け方は [Semantic Versioning](https://semver.org/lang/ja/) に従います。1.0.0 までは、マイナーバージョンで互換性のない変更が入ることがあります。

## [Unreleased]

## [0.1.0] - 2026-12-25

最初の公開版です。

### Added

- 1リポジトリに1つのチャンネルと、そこに常駐するメインエージェント。依頼を計画とタスクに分け、終わったら報告を1つにまとめる
- Claude Code と Codex を ACP（Agent Client Protocol）で動かすタスク。タスクごとに専用の git worktree とブランチを使い、依存関係と同時実行数の上限に従って進める
- 権限の承認、エージェントからの質問、計画の承認、直らなかった CI を1か所に集める Inbox
- GitHub 連携。issue とプルリクエストを手元に複製して表示し、タスクの結果からプルリクエストを作る。失敗した CI は2回まで自動で直し、オーナー、組織のメンバー、コラボレーターのコメントは担当エージェントに渡す
- 画面からの承認とマージ。GitHub にないリポジトリでは、手元でのマージ
- 終了や再起動のあと、続きから再開するエージェント
- Apple シリコンと Intel の両方で動く macOS アプリと、インストール用のスクリプト

[Unreleased]: https://github.com/tarabakz25/saihai/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/tarabakz25/saihai/releases/tag/v0.1.0
