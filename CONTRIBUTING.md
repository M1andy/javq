# 参与 javq 开发

请先搜索[已有 Issue](https://github.com/M1andy/javq/issues)。报告问题时提供 Windows 版本、javq 版本、复现命令和脱敏日志。涉及安全问题时请按[安全报告指南](SECURITY.md)私下联系维护者。

## 本地验证

请在 Windows 上安装稳定版 Rust、rustfmt、Clippy 和 MSVC C++ 工具链。进入仓库根目录后运行以下命令。

```powershell
cargo fmt -- --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo build --locked --release
cargo test --locked --release
.\target\release\javq.exe pack
```

集成测试会编译一个 Rust 测试程序来模拟子进程，使用独立临时目录，不需要真实视频或 GPU。手工测试也请使用独立队列，避免写入日常使用的数据库。发布包只包含程序、README 和许可证。

## 提交与发布

- 一个 PR 聚焦一个问题。请附验证结果，涉及队列结构时说明旧数据库的兼容性。请勿提交个人配置、数据库、断点和日志。
- 提交标题使用 Conventional Commits，例如 `fix(queue): 保留中断任务的输出路径`。维护者可按变更内容为 PR 添加 `bug`、`enhancement`、`documentation`、`dependencies` 或 `breaking-change` 标签。
- 发布前请同步更新 `Cargo.toml` 和 `Cargo.lock` 中的项目版本，并确认目标提交通过 CI。
- 从目标提交推送新标签即可触发发布。例如发布 1.2.3 时运行 `git tag -a v1.2.3 -m "v1.2.3"` 和 `git push origin v1.2.3`。每个新标签都会发布，形如 `v1.2.3-rc.1` 的标签会标为预发布版。
- [工作流](.github/workflows/ci.yml)会重新构建、运行测试，再发布 ZIP、SHA-256 清单和发布说明。说明按 PR 标签分类，同时列出上一个可达标签以来最近 100 条主线非合并提交。
