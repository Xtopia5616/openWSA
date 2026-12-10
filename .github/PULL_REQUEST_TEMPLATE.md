## 变更内容

## 关联 issue 或 ADR

## 测试

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] 涉及脚本的改动跑了 `python3 -m unittest discover -s image/tests` 与 `tools/cloud/tests`、`python3 tools/dev/check-links.py .`
- [ ] 涉及 Windows API 的改动已在 Windows 11 上实测，附 doctor 输出或日志

## 许可证

- [ ] 提交用 `git commit -s` 签署 DCO（全文见 [DCO](../DCO)）
- [ ] 新增目录已在 [LICENSES/README.md](../LICENSES/README.md) 登记许可证
