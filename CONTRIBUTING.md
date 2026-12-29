# Contributing to PDF Studio

感谢参与！以下是最小约定。

## 开发环境
- Windows 10/11（当前主要目标平台）
- Node.js 20+
- Rust stable（`rustup`）
- WebView2（Win11 自带）

## 本地启动
```powershell
npm install
npm run fetch:pdfium   # 下载 PDFium 原生库（首次）
npm run tauri:dev
```

## 构建安装包（NSIS）
```powershell
npm run tauri:build
# 产物：target/release/bundle/nsis/*.exe
```

## 测试
```powershell
cargo test -p pdf-core --all-targets
npm run build   # 前端构建校验
```

## 提交规范
- 小步提交，提交信息用祈使句，例如：`fix: 修正缩略图缓存 LRU 清理边界`。
- 涉及 UI 改动请附截图或说明。
- 不要提交 `node_modules/`、`target/`、`dist/`、`src-tauri/pdfium/`（已在 `.gitignore`）。

## PR 流程
1. 从 `main` 拉分支：`feat/xxx` 或 `fix/xxx`。
2. 本地通过上述测试再提 PR。
3. 填写 PR 模板，等待 CI 绿灯。

如发现安全问题，请勿公开 issue，直接私下联系维护者。
