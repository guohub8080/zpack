# golden：CLI 输出与加密互操作回归基线

帮助文本、报错文案与加密互操作夹具均作为 Rust 实现的回归基线入库（Go CLI 已退役，这些文件从此作为独立权威基线维护）。

## help/

`zpack <命令> --help` 的 stdout，一条命令一个文件：根命令是 `root.txt`，子命令按路径命名（如 `completion_bash.txt`）。

- `src/contract/catalog.rs`（帮助文本的素材表）由 `rust-core/src/contract/gen_catalog.py` 从这些文件生成，勿手改。
- 改动任意命令的帮助文案时：编辑对应的 `rust-core/tests/golden/help/<name>.txt` → 运行 `python3 rust-core/src/contract/gen_catalog.py` → 运行 `cargo test -p rust-core` 验证通过。

## crypto/

真实产物互操作测试夹具（测试用 throwaway 密钥，非生产密钥）：

| 文件 | 来源 |
|---|---|
| `go_private_pkcs1.pem` / `go_public.pem` | 2048 位 PKCS#1 私钥与 PKIX 公钥 |
| `go_private_pkcs8.pem` | 同一把钥匙的 PKCS#8 包装 |
| `go_public.pem.b64` | 多行 Base64 包装的 PEM |
| `pkcs1_public.pem` | PKCS#1 公钥包装 |
| `cert_rsa_public.pem` | 自签证书提取的 RSA PKIX 公钥 |
| `ec_public.pem` / `ec_private_pkcs8.pem` | 非 RSA（EC）密钥，测试拒绝路径 |
| `go_direct.plaintext` / `go_direct.b64` | 短明文 + 直接 RSA-OAEP 密文 |
| `go_hybrid.plaintext` / `go_hybrid.b64` | 15600 字节明文 + 混合加密（RSA + AES-256-GCM）密文 |
