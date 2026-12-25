# 发布安装包


GitHub Actions 提供两个工作流：

- `CI`：在分支推送和 Pull Request 时，检查 Linux/macOS 的代码格式、静态检查和测试。
- `Release`：推送版本标签后，构建 macOS Apple Silicon、Linux x86_64 和 Linux ARM64 三种安装包，测试通过后发布到 GitHub Releases，并附上 `SHA256SUMS` 校验文件。

发布前修改 `Cargo.toml` 中的版本号，执行 `cargo check` 更新 `Cargo.lock` 并提交。随后推送对应标签，例如：

```sh
git tag v0.1.1
git push origin v0.1.1
```

标签必须与 `Cargo.toml` 中的版本号一致。包含 `-` 的版本号会标记为预发布版本。发布流程会先上传所有安装包，再公开 Release；失败的草稿可以通过重新运行工作流继续发布。

也可手动运行 `Release` 工作流，只构建安装包而不发布。工作流需要仓库启用 Actions，使用内置的 `GITHUB_TOKEN`，无需配置个人 Token。

Linux 发布包使用 musl 静态链接。macOS 发布包面向 macOS 11 及以上，目前未提供 Developer ID 签名和公证。

在本地打包已编译的程序，例如 macOS Apple Silicon：

```sh
sh scripts/package-release.sh v0.1.1 aarch64-apple-darwin target/release
```

产物保存在 `dist/`，命名为 `feishu-wol-v<版本>-<target>.tar.gz`，包含两个可执行文件、安装脚本和 README。
