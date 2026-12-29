# 内置离线 OCR 运行时说明（自包含、无需外部守护进程）

本目录包含随 PDF Studio 一起打包的最小离线 Tesseract OCR 运行时与模型，开箱即用：

- `tesseract.exe`：基于官方 Tesseract **5.3.4** 源码使用 MSVC 2022 (v143) 自行编译的 x64 单文件可执行程序。
  - 静态 C/C++ 运行时（`/MT`），经 `dumpbin /dependents` 验证**仅依赖系统 `KERNEL32.dll`**，不依赖 VC++ Redist 或其他第三方 DLL。
  - 裁剪配置：`BUILD_SHARED_LIBS=OFF`、`BUILD_TRAINING_TOOLS=OFF`、`GRAPHICS_DISABLED=ON`、`WIN32_MT_BUILD=ON`、`DISABLED_LEGACY_ENGINE=ON`（仅 LSTM 引擎 `--oem 1`，体积更小且与 tessdata_fast 模型匹配）、`DISABLE_TIFF/ARCHIVE/CURL=ON`、OpenMP 与系统 ICU 关闭。
  - Leptonica **1.85.0** 同样静态编译，关闭 PNG/JPEG/TIFF/GIF/WebP/OpenJPEG/zlib 等全部外部编码库，仅保留内置无依赖的 BMP/PNM 图像读取；应用层将 PDFium 渲染的像素编码为带精确 DPI 分辨率头（biXPelsPerMeter）的无损 24-bit BMP 写入临时文件供引擎读取，确保 LSTM 按正确物理分辨率归一化字符尺寸，OCR 结果以 TSV（`tessedit_create_tsv 1`）词级坐标输出，再映射回 PDF 页面 pt 坐标系生成 `3 Tr` 隐形中文 CID 文本层，**绝不替换原始页面像素**。
- `tessdata/chi_sim.traineddata` 与 `tessdata/eng.traineddata`：官方 `tessdata_fast` 量化快速模型（简体中文字符 + 英文与数字混合识别）。
- 许可证：
  - Tesseract 采用 Apache-2.0（见 `LICENSE-Tesseract-Apache-2.0.txt`），模型 tessdata 同样为 Apache-2.0。
  - Leptonica 采用 BSD-2-Clause 风格许可证（见 `LICENSE-Leptonica-BSD.txt`）。

运行时解析顺序：优先使用本目录（安装后位于可执行文件同级 `ocr/`，开发/测试位于 `src-tauri/ocr/`）；若缺失则回退到系统 `PATH` 中的 Tesseract 与本地 tessdata 目录。所有 OCR 子进程均以 `CREATE_NO_WINDOW` 后台无窗口方式启动，支持取消时立即终止子进程并清理临时目录。
