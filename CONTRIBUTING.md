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
npm run fetch:pdfium   # 下载 PDFium 原生库（首次，或离线时手动放置）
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
npm run build
node scripts/check-changelog.mjs
```

## 提交规范
- 小步提交，提交信息用祈使句，例如：`fix: 修正缩略图缓存 LRU 清理边界`。
- 不要提交 `node_modules/`、`target/`、`dist/`、`src-tauri/pdfium/`（已在 `.gitignore`）。

## 变更日志（CHANGELOG）——强制规范
本项目使用 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 格式，版本号遵循 [SemVer](https://semver.org/lang/zh-CN/)。

- 任何**用户可见的改动**（新功能、行为变更、修复、破坏性变更、安全修复）都必须在 `CHANGELOG.md` 的 `## [Unreleased]` 下按标准分类追加条目：
  `### Added` / `### Changed` / `### Deprecated` / `### Removed` / `### Fixed` / `### Security`。
- 条目面向用户、一句话说清"改了什么、影响什么"，可附 PR/Issue 链接。
- 发布时把 `[Unreleased]` 提升为具体版本号与日期（如 `## [0.2.0] - 2026-01-01`）。

### 如何"必须写"标准变更日志（强制机制）
1. **PR 模板**：`.github/pull_request_template.md` 内置"变更日志"必勾选项。
2. **CI 强制**：工作流 `.github/workflows/changelog.yml`（检查名 `Changelog / Validate changelog`）会在每个 PR 上：
   - 运行 `scripts/check-changelog.mjs` 校验 `CHANGELOG.md` 结构（标题、`[Unreleased]`、标准分类、至少一条条目）；
   - 运行 `scripts/require-changelog-entry.mjs` 校验**本 PR 是否修改了 `CHANGELOG.md`**；未修改则**失败**。
   - 例外：分支名以 `dependabot/` 开头，或 PR 带 `skip-changelog` 标签，或 `docs/`、`ci/`、`chore/` 分支。
3. **合并硬门槛（已在 `main` 分支保护启用）**：`main` 已开启 *Require status checks to pass before merging*，
   必需检查为 `Rust core tests`、`Frontend build`、`Tauri check (Windows)` 与 `Validate changelog`（均为 **Job 名称**，
   不要写成工作流名 `CI` 或 `Changelog / Validate changelog`，否则会配置出永不回报的必需检查而卡死合并）。
   基线拉取或差异计算失败时 Changelog 校验按失败处理（fail-closed），不会放行。

## PR 流程
1. 从 `main` 拉分支：`feat/xxx` 或 `fix/xxx`。
2. 更新代码 + 更新 `CHANGELOG.md`。
3. 本地通过测试（见上）后提 PR，填写模板，等待 CI 绿灯。
