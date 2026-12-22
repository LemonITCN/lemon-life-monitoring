# 签名证书（公开部分）

Mac 与 Windows 的程序都用同一张 20 年自签代码签名证书「LemonLifeMonitoring Code Signing」（2026-12-22 生成，到 2046-12-17）。这里只放公开的证书和 SHA-1 指纹，私钥不进仓库：

- GitHub Secrets：`CODESIGN_P12`（p12 的 base64）、`CODESIGN_PASSWORD`
- 维护者本机 `~/.lemon-life-monitoring-secrets/`，务必备份，丢了就没法让新版本保持同一个签名

发版时会从成品里取出证书，和 `cert-sha1.txt` 核对，不一致就不发布。

## 更新签名

自动更新用另一把 Ed25519 密钥（2026-12-22 生成）：发版时给 `SHA256SUMS.txt` 签名，得到 `SHA256SUMS.txt.sig`；程序里编着公钥 `update-key.pub`，验签通过才会更新。私钥在 GitHub Secrets `UPDATE_SIGNING_KEY` 与本机 `~/.lemon-life-monitoring-secrets/update-signing.pem`。丢了的话，已经装出去的程序就再也不能自动更新。
