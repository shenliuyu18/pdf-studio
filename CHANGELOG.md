# Changelog

本文件格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本 SemVer](https://semver.org/lang/zh-CN/)。

新增条目请写入 `[Unreleased]` 段，并按标准分类：`Added` / `Changed` / `Deprecated` / `Removed` / `Fixed` / `Security`。
发布时把 `[Unreleased]` 改为具体版本号与日期。

## [Unreleased]

### Added
- 强制标准变更日志：Keep a Changelog 格式 + CI 校验（`Changelog / Validate changelog`）与 PR 模板必填项
- 手动 / tag(`v*`) 触发的构建工作流（仅上传 NSIS artifact，不创建 Release）

### Changed
- GitHub Actions 升级到 v7（checkout / setup-node / upload-artifact）
- Dependabot 改为按组聚合、限制打开 PR 数；开启漏洞警报与自动安全修复

### Fixed
- OCR 自动探测中文语言包：除应用自定义目录外，新增识别 `TESSDATA_PREFIX`、`PATH` 中 Tesseract 安装目录及常见系统安装目录，并通过 `--tessdata-dir` 优先以 `chi_sim+eng` 中英文混识（失败自动回退默认路径 `chi_sim+eng` 与纯 `eng`），修复本机已装中文包但应用未使用的问题；同时避免并发 OCR 临时文件互相覆盖
- 同步 README 中过时的测试数量、模块列表、包体积、OCR 说明、已知限制与路线图，并在 Windows Tauri CI 中加入 `pdf-studio` 单元测试执行
- 修复在 PATH 含 Git Bash `tar` 的 Windows 环境下执行 `npm run fetch:pdfium`（及 `tauri:dev` / `tauri:build`）误用 GNU tar 解析盘符路径而解压失败的问题
- 收紧变更日志 PR 门禁：基线拉取或差异计算失败时改为失败拦截（fail-closed），并移除 `--depth=1` 浅拉取以避免丢失共同祖先导致三点 diff 误判
- 清理 Rust 编译警告（冗余 `mut` 与引用上的无效 `.clone()`），恢复零警告构建
- 缓存 LRU 清理边界更稳健

## [0.1.0] - 2026-12-29

### Added
- Tauri v2 + Rust `pdf-core` 的轻量 PDF 编辑/预览桌面应用
- PDFium 原生渲染：多线程渲染池、缩略图磁盘缓存、页级懒加载
- 注释、文本/图片/矢量编辑、加密、签名、OCR、PDF/A 等能力
- GitHub Actions CI（Rust 测试 / 前端构建 / Tauri 检查）与 Dependabot
