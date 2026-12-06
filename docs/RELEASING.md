# 发版流程

从 2.0.23 起，安装包带应用内更新：设置页点「立即更新」即可下载、校验、安装并重启。
它依赖 GitHub Release 里的三个附件，以及一把**不能丢**的签名私钥。

## 签名私钥

- 位置：`%USERPROFILE%\.tauri\forxybrowser.key`（仓库外，无口令）。对应的公钥在 `src-tauri/tauri.conf.json` 的 `plugins.updater.pubkey`。
- **私钥丢失后，已安装 2.0.23 及以上的应用再也收不到一键更新**，只能让用户手动重装。请另外备份到安全的地方。
- 换机器出包：把私钥复制到同一位置，或设置环境变量 `TAURI_SIGNING_PRIVATE_KEY`（路径或内容）和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。

## 步骤

1. 改版本号，并保持一致：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`（`Cargo.lock` 会自己跟着变），以及 `package-lock.json`、`ui-kit/package-lock.json` 的根版本号。
2. 跑测试：`npm run typecheck`、`npm test`，以及在 `src-tauri` 下 `cargo test`。
3. 出包：`powershell -File scripts/build-release.ps1`。产物在 `src-tauri/target/release/bundle/nsis/`：
   - `forxybrowser_<版本>_x64-setup.exe`
   - `forxybrowser_<版本>_x64-setup.exe.sig`（签名）
   - `latest.json`（更新清单）

   脚本最后会自检三个文件是不是同一版、签名对不对得上；不通过时以非零状态退出。
4. 提交、打标签 `v<版本>`、推送，把 `main` 快进到这个提交。
5. 发布，三个文件必须一起传：

   ```powershell
   gh release create v<版本> `
     src-tauri/target/release/bundle/nsis/forxybrowser_<版本>_x64-setup.exe `
     src-tauri/target/release/bundle/nsis/forxybrowser_<版本>_x64-setup.exe.sig `
     src-tauri/target/release/bundle/nsis/latest.json `
     --latest --title "forxybrowser v<版本>" --notes-file <发布说明文件>
   ```

6. 验证：匿名访问 `https://github.com/fengyi520/forxybrowser/releases/latest/download/latest.json`，其中的 `version` 应是刚发布的版本。

## 注意

- 应用内更新读的是**最新**正式 Release 的 `latest.json`，草稿和预发布都不算。`latest.json` 里的版本必须比用户已装的高，否则不会提示。
- 装了 2.0.22 及更早版本的应用没有更新器，只会看到「打开发布页」，需要手动安装一次 2.0.23 或更高版本。
- 更新流量走系统代理的条件是：系统代理开着且连得上。代理客户端没开时自动直连。
