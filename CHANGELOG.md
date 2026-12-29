# Changelog

本文件格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本 SemVer](https://semver.org/lang/zh-CN/)。

新增条目请写入 `[Unreleased]` 段，并按标准分类：`Added` / `Changed` / `Deprecated` / `Removed` / `Fixed` / `Security`。
发布时把 `[Unreleased]` 改为具体版本号与日期。

## [Unreleased]

### Added
- 深度对齐原生 Microsoft Office 桌面体验：Tauri 窗口改为无边框一体标题栏（`decorations: false` + `shadow: true`，消除原先系统标题栏与网页标题栏叠两层的问题），自绘最小化/最大化（还原图标切换）/关闭三键，支持标题栏拖拽与双击最大化，关闭含未保存更改时弹出原生风格「保存 / 不保存 / 取消」确认框；快速访问工具栏支持下拉菜单勾选常用命令、右键任意功能区按钮添加/移除、右键 QAT 项移除与一键重置（持久化记忆，移除的原按钮保留在隐藏停靠容器中保证撤销等状态更新正常）；文件后台新增「另存为」页（文件名、保存目录、批注保存方式、直接保存或浏览位置，`Ctrl+Shift+S` / `F12` 打开）与「打印」页（实时页面预览、翻页预览、全部/当前/自定义页码范围、份数与总张数统计、按所选页与份数生成打印内容，`Ctrl+P` 或点击打印按钮直接进入）；状态栏支持右键「自定义状态栏」勾选显示项（状态消息/页码/渲染引擎/视图切换/缩放控件），点击页码可直接跳转页码；补齐此前缺失的 `i-folder` 图标符号
- 前端界面对齐 Microsoft Office 2024 Fluent 交互：标题栏集成快速访问工具栏（QAT）与居中 `Alt+Q` 命令/文档搜索（支持中英文关键词匹配与键盘上下选择执行）；按 `Alt` 显示 KeyTips 键位提示；功能区支持 `Ctrl+F1`、双击选项卡、右键「功能区显示选项」在完整/仅选项卡/悬停自动隐藏间切换，仅显示选项卡时点击可浮动预览；选中批注工具自动出现「批注格式」上下文选项卡（色板、线宽与透明度预设）；文件后台重构为「开始（最近使用文档与快速操作）/信息/导出与转换/选项」多页视图；新增 Office 2024 彩色、深灰色、黑色与跟随系统主题（可在选项页或标题栏一键循环切换）；升级状态栏视图切换与缩放交互、带图标和快捷键提示的 Fluent 右键菜单及支持 `Ctrl+Enter` 提交的 Fluent 对话框
- 强制标准变更日志：Keep a Changelog 格式 + CI 校验（`Changelog / Validate changelog`）与 PR 模板必填项
- 手动 / tag(`v*`) 触发的构建工作流（仅上传 NSIS artifact，不创建 Release）

### Changed
- 按 Fluent 2 官方运动曲线与时长补齐界面动效：Ribbon 激活下划线随选项卡滑动（200ms EasyEase）、功能区折叠/展开高度过渡与浮动预览下滑展开（180~220ms Decelerate）、文件后台与侧栏分轨滑入/淡入及子页快速淡切、对话框 `scale` 弹入与遮罩淡入并支持退场回缩动画、菜单/下拉/命令搜索浮层 `scale`+位移入场与加速退场、左侧导航窗格宽度平滑收起且内部不挤压、KeyTips 角标弹入与状态文字微过渡；支持 `prefers-reduced-motion` 并在「文件 → 选项」新增「界面动效」开关
- 完善 PDF 阅读键盘交互：修正聚焦在查找框或对话框时按方向键、`+`/`-` 会误触翻页或缩放的问题；`Esc` 按层级关闭菜单、对话框、后台视图或退出批注工具；补齐「图片编辑」按钮此前缺失的 SVG 图标与页面 favicon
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
