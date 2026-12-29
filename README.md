# PicoView 📷

[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-1.87%2B-orange.svg)
![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey.svg)

> 基于 **Rust + GPUI** 的原生 GPU 加速、轻量、秒开的桌面看图工具。

PicoView 不依赖 WebView / Electron，直接由 GPUI（Zed 的 UI 框架）驱动原生 GPU 渲染。启动即用：支持默认最大化窗口、全屏浏览、滚轮缩放与拖拽平移、胶片导轨、EXIF 信息、动图播放、近期记录、复制到剪贴板与移入回收站。

---

## ✨ 特性

### 看图体验

- **原生 GPU 渲染**：无 WebView，单二进制启动；窗口背景在 macOS 下启用原生毛玻璃效果，并叠加取自当前照片的柔和环境光。
- **缩放与平移**：鼠标滚轮 / 触控板无级缩放（0.2x ~ 15x）；放大后可拖拽平移；双击在「适应屏幕」与 `2.5x` 之间切换。
- **翻页与预加载**：方向键 / `Space` / 侧边箭头翻页；保留最近解码缓存并延迟预加载相邻照片；长按连翻时自动防抖跳过中间帧。
- **无损旋转**：`R` / `Shift + R` 顺逆时针 90° 旋转，仅改变显示方向，不改写原文件。
- **胶片导轨**：`T` 展开 / 收起底部缩略图导轨，打开时自动居中到当前照片，支持滚轮横向滚动；仅渲染可视区附近条目，大目录下仍保持流畅。
- **EXIF 与属性面板**：`I` 查看文件名、尺寸、大小、路径、相机与镜头型号、光圈、快门、ISO、焦距及拍摄时间。
- **动图支持**：GIF / 动画 WebP 逐帧播放。
- **系统集成**：拖拽文件或文件夹到窗口即可打开；支持命令行传参、macOS 文件关联（`Open With`）；`⌘C` / `Ctrl+C` 复制图片到剪贴板（自动以原图分辨率编码）；`Delete` / `Backspace` 确认后移入系统回收站；近期浏览记录持久化在本地数据目录 `PicoView/recents.json`。

### 窗口与全屏

- **默认最大化启动**：还原时窗口为屏幕约 80% 并自动居中，最小尺寸 `640 × 480`。
- **自定义窗口控制**：无系统标题栏，欢迎页与看图页右上角提供最大化 / 还原与关闭按钮。
- **可调整窗口大小**：支持拖拽边缘与四角调整大小（Linux 下由应用自绘八向调整热区）。
- **沉浸式全屏**：`F` / `F11` 或底栏全屏按钮切换系统全屏；全屏时隐藏顶栏、底栏、胶片导轨、EXIF 面板与窗口调整热区，仅保留纯净画面；`Esc` 或再次按 `F` / `F11` 退出。
- **随时退出**：`Q`（或 macOS 的 `⌘Q` / 其他平台的 `Ctrl+Q`）直接退出应用。

### 性能与稳定性

- **分级解码**：默认以长边 `2400px` 上限解码静态图用于屏幕展示；放大超过 `1.25x` 时后台自动加载 1:1 全分辨率原图，复制到剪贴板时也优先使用原图。
- **JPEG reduced IDCT**：JPEG 主图与缩略图使用 `zune-jpeg` 在解码阶段直接降采样，减少解码耗时与峰值内存。
- **SIMD 缩放**：缩放使用 `fast_image_resize` 的 SSE4.1 / AVX2 / Neon 卷积重采样；不透明图片跳过 alpha 预乘 / 还原。
- **减少重复 I/O**：解码时直接复用已读入内存的字节缓冲解析 EXIF 方向，不再二次读盘；EXIF 面板参数在打开时按需解析。
- **缓存控制**：最近照片解码缓存 LRU（3 张，Windows 下 2 张）；胶片缩略图 128px，最多 2 路并发解码、64 张上限缓存，被淘汰的路径自动丢弃结果。
- **渲染稳定**：本地 patch 的 GPUI 修复了纹理图集在 GPU 仍引用时提前销毁导致的崩溃；主图元素按照片 epoch 重新挂载，避免动图切换静态图时帧索引越界。

---

## ⌨️ 快捷键

| 操作 | 快捷键 / 鼠标动作 |
| :--- | :--- |
| **退出应用** | `Q` / `⌘Q`（macOS）/ `Ctrl + Q`（Windows/Linux） |
| **关闭查看器 / 返回欢迎页** | `Esc`（非全屏时）/ `L` / 顶栏返回箭头 / 底栏关闭按钮（从欢迎页打开时返回欢迎页；外部打开时退出应用） |
| **退出全屏** | `Esc` / `F` / `F11`（全屏时优先退出全屏） |
| **全屏** | `F` / `F11` / 底栏全屏按钮 |
| **下一张** | `→` / `PageDown` / `Space` / 右侧箭头按钮 |
| **上一张** | `←` / `PageUp` / 左侧箭头按钮 |
| **放大** | 鼠标滚轮 / 触控板 / `↑` / `+` / `=` / 底栏 `+` 按钮 |
| **缩小** | 鼠标滚轮 / 触控板 / `↓` / `-` / 底栏 `-` 按钮 |
| **适应屏幕（重置）** | `0` / 底栏缩放百分比按钮 |
| **预设缩放倍数** | 数字键 `1` ~ `9`（以适应屏幕为 `1x`，分别预览 `1x` ~ `9x`） |
| **1:1 ↔ 2.5x** | 鼠标双击图片 |
| **顺时针 / 逆时针旋转** | `R` / `Shift + R` |
| **胶片导轨** | `T`（展开 / 收起） |
| **EXIF 与属性面板** | `I`（打开 / 关闭） |
| **复制图片到剪贴板** | `⌘C`（macOS）/ `Ctrl + C`（Windows/Linux） |
| **选择图片打开** | `⌘O`（macOS）/ `Ctrl + O`（Windows/Linux） |
| **移入系统回收站** | `Delete` / `Backspace`（弹出确认） |
| **欢迎页退出** | `Esc` / `Q` / 右上角关闭按钮 |

> 鼠标：滚轮缩放；放大后按住左键拖拽平移；胶片导轨滚轮横向滚动；点击侧边箭头翻页；拖拽窗口边缘或四角调整大小。

---

## 📄 支持格式

`.jpg` / `.jpeg`、`.png`、`.webp`（含动画）、`.gif`（含动画）、`.bmp`、`.tiff` / `.tif`

打开单张图片时会自动扫描其所在目录作为同级照片列表；拖入或打开文件夹则会加载该文件夹（非递归）内的全部支持图片，并按文件名不区分大小写排序。HEIC / RAW 等格式暂不支持。

---

## 🚀 构建与运行

### 环境要求

- **Rust 1.87+**（Edition 2024，依赖 `fast_image_resize` 的 MSRV；建议使用最新 stable）
- **macOS**：安装 Xcode Command Line Tools 即可编译（已启用 `gpui` 的 `runtime_shaders`，无需完整 Metal 工具链）
- **Windows**：MSVC 工具链
- **Linux**：可用的 Vulkan 驱动与常见图形开发库（如 `libxkbcommon-dev`、`pkg-config`、`libwayland-dev` / X11 开发包）

### 开发运行

```bash
cargo run -p picoview-app

# 直接打开指定图片或文件夹
cargo run -p picoview-app -- /path/to/your/photo.jpg
cargo run -p picoview-app -- /path/to/photos
```

### 测试与发布

```bash
cargo test --workspace
cargo build --release -p picoview-app

# macOS 打包 PicoView.app 与 .dmg（含图标与图片文件关联）
bash scripts/package-macos.sh
```

输出产物：

- **二进制**：`target/release/picoview`（Windows 下为 `target/release/picoview.exe`）
- **macOS 安装包**：`target/release/bundle/PicoView.app` 与 `target/release/bundle/PicoView_<version>_<arch>.dmg`

GitHub Actions（`.github/workflows/release.yml`）会在推送 `v*` 标签时自动构建并上传 macOS `.dmg` 与 Windows `.exe`。

---

## 📁 目录结构

```text
PicoView/
├── Cargo.toml                    # Workspace 与本地依赖 patch 配置
├── app-icon.svg                  # Picasa 风格光圈图标
├── assets/
│   ├── icons/                    # 各平台打包图标 (.icns, .ico, .png)
│   └── macos/Info.plist.in       # macOS .app 配置模板（含图片文件关联）
├── scripts/
│   └── package-macos.sh          # macOS .app / .dmg 打包脚本
├── vendor/                       # 本地 patch 的第三方依赖
│   ├── gpui-0.2.2/               # 修复纹理图集过早销毁导致的 GPU 崩溃
│   ├── proc-macro-error2-2.0.1/  # 修复 future-incompat 警告
│   └── xattr-0.2.3/              # 适配新版 libc 的 ENOATTR 移除
└── crates/
    ├── picoview-core/            # 纯核心库（无 UI 依赖）
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs            # 模块导出
    │       ├── models.rs         # 数据模型 (MediaItem / ExifData / RecentItem)
    │       ├── scanner.rs        # 同级目录扫描、文件类型判断与排序
    │       ├── exif.rs           # EXIF 拍摄参数与方向解析 (kamadak-exif)
    │       └── recents.rs        # 近期浏览记录持久化 (recents.json)
    └── picoview-app/             # GPUI 原生桌面应用
        ├── Cargo.toml
        └── src/
            ├── main.rs           # 应用入口、窗口配置与外部打开事件
            ├── assets.rs         # 内嵌 SVG 图标资源
            ├── image_loader.rs   # 图像解码、EXIF 方向校正、分级缩放、SIMD 重采样与缩略图
            ├── app_state.rs      # 应用状态、LRU 缓存、预加载、缩略图队列与键鼠事件
            └── views/
                ├── mod.rs        # 主题配色与窗口最大化按钮
                ├── welcome.rs    # 欢迎页（近期浏览与文件选择）
                ├── viewer.rs     # 看图视口（缩放、平移、翻页、旋转、环境光）
                ├── filmstrip.rs  # 底部悬浮胶片导轨（虚拟化与按需加载）
                ├── toolbar.rs    # 经典悬浮控制底栏
                └── exif_panel.rs # EXIF 与属性悬浮面板
```

---

## 🔧 本地依赖补丁

根目录 `Cargo.toml` 通过 `[patch.crates-io]` 指向 `vendor/` 中的修改版本：

| Crate | 修改原因 |
| :--- | :--- |
| `gpui 0.2.2` | 纹理图集延迟销毁：避免在途 GPU 指令仍引用纹理时释放导致 `ERROR_DEVICE_LOST` / 崩溃；对失效的待上传纹理做防御性跳过 |
| `xattr 0.2.3` | 新版 `libc` 移除 `ENOATTR`，Linux / Android 改用 `ENODATA` |
| `proc-macro-error2 2.0.1` | 修复 `E0365` 私有 re-export 导致的 future-incompat 警告 |

---

## 📜 开源协议

本项目基于 [Apache License 2.0](LICENSE) 协议开源。
