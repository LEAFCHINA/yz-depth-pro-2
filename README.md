# YZ Depth pro2 Plug-in for BAE & Compatible Hosts (Windows x64 / macOS arm64)

**`YZ Tools` / `YZ Depth pro2`** -- 基于 Apple Depth Pro 2 的单目与视频因果 KV-Cache 深度估计效果插件（Windows `YZDepthPro2.aex` / macOS `YZDepthPro2.plugin`）。

- **仓库 / Repository**：<https://github.com/LEAFCHINA/yz-depth-pro-2>
- **下载 / Releases**：<https://github.com/LEAFCHINA/yz-depth-pro-2/releases>

![YZ Depth pro2 Preview](docs/images/depth_pro_2_preview.png)

支持 **BAE 0.2.12**、**BAE 0.2.13**、**BAE 0.2.15**、**BAE 0.2.16**、**BAE 0.2.17** 及兼容 `.aex` / `.plugin` 的宿主程序。采用 **Rust 原生插件外壳 + 独立本机推理守护进程（TCP + 共享内存零拷贝）** 架构（Windows 使用 CUDA + 命名共享内存，macOS Apple Silicon 使用 MPS/CPU + `0o600` 文件映射 `mmap`），自动跟随 BAE 界面中英文语言，切换后期参数时直接命中内存缓存（`< 2 ms`），无需重跑神经网络。

> **重要许可提示 / License Notice**
>
> - 本仓库插件与守护进程代码采用 **MIT** 许可，**不包含任何模型权重**，也不包含任何 Adobe SDK 头文件。
> - Apple Depth Pro 2 模型权重由用户在首次使用时经确认后按需下载至 `%LOCALAPPDATA%\BAE\YZDepthPro2\models\`（若检测到旧版 `DepthPro2\` 目录已有数据则自动沿用以保留已下载权重），受 **Apple Machine Learning Research Model License Agreement** 约束，**仅限非商业研究与学术用途**。详情见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

---

## 功能特性 / Features

- **多档模型**：`Small (97 MB)` / `Base (386 MB)` / `Large (1.3 GB)` / `Huge+ (3.5 GB)`，按需下载。
- **时序一致性**：支持单帧模式与 `Video Causal KV-Cache`（滑窗 `2..=16` 帧，自动检测非连续跳转与分辨率变更并重置缓存）。
- **完整位深支持**：8 bpc（`0..=255`）、16 bpc（AE `0..=32768`）、32 bpc 浮点 HDR（自动执行 Linear -> sRGB 输入转换，原始逆深度与米制深度模式输出无截断浮点值，天空无穷远安全处理为有限值）。
- **实时后期调整**：LRU 内存缓存（16 帧）保存原始逆深度与焦距；调整 `Output Mode`、`Depth Mapping`、`Near Clip`、`Far Clip`、`Gamma`、`Invert`、`Preserve Alpha` 不触发重新推理。
- **四类输出模式**：`Normalized Z-Depth`、`Inverse Depth (Raw F32)`、`Metric Z Depth (Meters F32)`、`Turbo Colormap`。
- **自动中英文界面**：优先读取 `%APPDATA%\BAE\preferences.json` 的 `appearance.language`，再回退环境变量（`YZ_DEPTHPRO2_LANG` / `BAE_LANG` / `LC_ALL` / `LC_MESSAGES` / `LANG`）与系统语言，16 个参数与原生窗口全部自动切换中英文。
- **首次下载确认与非商业许可提示（v0.1.2）**：缺失模型权重时不再静默自动下载，而是先弹出原生中英文确认框，列出待下载文件、总大小、Apple CDN 来源、SHA-256 校验说明及 Apple `LICENSE_MODEL` 仅限非商业研究声明。点击 **取消 / Cancel** 或在下载中途取消后，不会在后续帧刷新时自动重试；如需重新启用，点击参数 `#15` **清理缓存 / Clear Cache** 或手动放入模型文件即可。
- **强制 SHA-256 完整性校验（v0.1.2）**：所有 5 个官方 Apple CDN `.pt` 权重均内置真实 SHA-256；下载流写入 `.part` 临时文件并在替换前强校验（失败即删 `.part`），加载既有本地权重前同样校验一次（缓存 `(路径, 大小, mtime)`，无逐帧开销）。
- **原生下载进度窗与取消按钮**：确认下载后自动弹出原生 Win32 进度条（macOS 同时显示带 **取消下载 / Cancel Download** 按钮的可中止对话框与分段通知），实时显示已下载大小、总大小、下载速度、剩余时间、文件名与保存目录，点击 **取消 / Cancel** 可立即中止并清理 `.part` 临时文件，且不再自动重试。
- **一键安装与缺失环境引导（v0.1.4）**：发布包内置 **`Install.bat` / `Uninstall.bat`**（Windows）与 **`Install.command` / `Uninstall.command`**（macOS），双击即可自动托管 `worker/` 到数据目录（装完可安全删除下载文件夹），自动检测 NVIDIA GPU（`cu128`）或 CPU 与 `uv` 工具，并在安装前给出透明确认（不修改系统全局 Python、不提前下载模型权重）。若手动只复制了插件文件，首次渲染会弹出一次原生中英文引导提示（可在 `#16` 帮助弹窗直接查看 Python 环境状态）。
- **实时中断响应（BAE 0.2.16+）**：宿主触发 `PF_ABORT` 时直接返回 `PF_Interrupt_CANCEL`，拖动时间轴预览时干净丢弃过期帧，不闪烁未处理的原画面。
- **版本与模型帮助弹窗**：点击效果控件标题栏的 **选项... / Options...** 或参数 `#16` **版本与模型下载... / Version & Downloads...**，查看当前版本、守护进程/GPU 状态、本地 5 个模型权重下载状态、精确存放目录与官方直链，一键打开文件夹、打开下载页或复制全部链接（不会在添加效果时自动弹出）。
- **单进程保护与看门狗兼容**：不启用 `PF_OutFlag2_SUPPORTS_THREADED_RENDERING`，保证单一 runner 避免显存与 KV-Cache 竞争；首次下载/加载通过实时进度帧与轻量保活脉冲配合 `PF_ABORT` 检查，防止触发宿主 30 秒空闲 CPU 看门狗。
- **无控制台自动拉起**：通过 `CreateProcessW`（`bInheritHandles = 0` + `CREATE_NO_WINDOW`）后台启动守护进程（不继承宿主管道、不卡死退出），空闲默认 30 分钟自动退出。

## 环境要求 / Requirements

- Windows 10 21H2+ / Windows 11 x64
- NVIDIA GPU（RTX 50 系 Blackwell `sm_120` 需 PyTorch `cu128`；其他 CUDA GPU 可正常回退）
- [uv](https://docs.astral.sh/uv/)（用于创建隔离的 Python 3.12 环境，不污染系统 Python）
- Rust toolchain（仅从源码编译 `.aex` 时需要）

## 安装与使用 / Install & Usage

### 方式一：一键安装（推荐所有用户 / Recommended One-Click Install）

1. 从 [Releases](https://github.com/LEAFCHINA/yz-depth-pro-2/releases) 下载对应系统的压缩包并**完整解压**。
2. 先关闭 BAE，然后双击运行解压目录根目录的：
   - **Windows x64**：**`Install.bat`**
   - **macOS Apple Silicon (`arm64`)**：**`Install.command`**（首次若提示“无法打开”，请右键选择“打开”，或在终端执行 `xattr -cr Install.command Uninstall.command scripts/`）
3. 安装脚本会先展示**安装计划**（插件路径、独立托管的 `worker/` 路径、检测到的显卡/后端、是否需要安装 `uv`），明确提示**不会修改系统全局 Python** 且**不会提前下载模型权重**，确认后自动完成全部环境配置。
4. 安装完成后，**你可以安全删除下载的压缩包和解压目录**，不会影响插件运行。
5. 重新打开 BAE，在 **效果 ▸ YZ Tools ▸ YZ Depth pro2** 中添加效果；卸载时双击 **`Uninstall.bat`** 或 **`Uninstall.command`**（默认保留已下载的 `models\` 模型权重）。

<details>
<summary>方式二：高级 / 手动安装（开发者）/ Advanced Manual Install</summary>

#### Windows 源码或手动创建环境

```powershell
cd worker
uv venv --python 3.12
uv pip install --python .\.venv\Scripts\python.exe -r requirements.txt
uv pip install --python .\.venv\Scripts\python.exe torch==2.11.0+cu128 torchvision==0.26.0+cu128 --index-url https://download.pytorch.org/whl/cu128 --reinstall-package torch --reinstall-package torchvision
cd ..

# 源码目录安装（默认复用仓库内 worker，不复制 .venv）：
.\scripts\install.ps1

# 或指定托管副本 / 自定义模型目录：
.\scripts\install.ps1 -Managed -SetupWorker -ModelsDir "D:\models\depthpro2"
```

> RTX 50 系（Blackwell `sm_120`）必须安装 `cu128` 版 PyTorch；不要直接运行未指定 `--index-url` 的 `pip install torchvision`，否则可能将 `torch+cu128` 覆盖为 CPU 版。

安装完成后，重启 BAE 或在 **首选项 ▸ 插件和脚本文件夹** 点击 **重新查找**，在 **效果 ▸ YZ Tools ▸ YZ Depth pro2** 中添加效果。

</details>

> 切换 BAE 界面语言后，BAE 会缓存参数名：删除 `%LOCALAPPDATA%\BAE\Cache\aex-plugins.json`（Windows）或 `~/Library/Caches/BAE/aex-plugins.json`（macOS）后重启 BAE 即可刷新为新语言。

## 参数说明 / Parameters

| ID | 参数（中文 / English） | 默认值 | 说明 |
| --- | --- | --- | --- |
| 1 | `模型档位` / `Model Tier` | `均衡 B` | `S` / `B` / `L` / `H+` |
| 2 | `时序模式` / `Temporal Mode` | `单帧独立` | 单帧 / 视频防抖（KV 缓存） |
| 3 | `时序缓存帧数` / `KV Cache Frames` | `8` | 因果模式滑窗帧数（`2..=16`） |
| 4 | `最大推理边长` / `Max Resolution` | `1280 px` | 推理前最长边上限（输出自动双线性还原至原尺寸） |
| 5 | `输入色彩空间` / `Input Color Space` | `自动` | 32f 按 Linear 转 sRGB / `sRGB` / `Linear` |
| 6 | `焦距模式` / `FoV Mode` | `自动估计` | 自动估计焦距 / 手动焦距（px） |
| 7 | `手动焦距 (px)` / `Manual Focal (px)` | `1000.0` | 手动焦距（原图宽像素尺度） |
| 8 | `输出模式` / `Output Mode` | `归一化深度图` | 归一化 / 原始逆深度 F32 / 真实米制深度 F32 / Turbo 伪彩 |
| 9 | `深度映射` / `Depth Mapping` | `逆深度` | 近白远黑逆深度 / 线性米制 |
| 10 | `近裁切 (米)` / `Near Clip (m)` | `0.50` | 近裁剪距离（米） |
| 11 | `远裁切 (米)` / `Far Clip (m)` | `50.00` | 远裁剪距离（米） |
| 12 | `伽马 (Gamma)` / `Gamma` | `1.00` | 归一化模式 Gamma 调整 |
| 13 | `反相深度` / `Invert` | `false` | 反转近远 |
| 14 | `保留透明通道` / `Preserve Alpha` | `true` | 保留输入图层 Alpha |
| 15 | `缓存管理` / `Cache` | Button | `清理缓存` / `Clear Cache` |
| 16 | `帮助与模型` / `Help & Models` | Button | 打开 `版本与模型下载...` / `Version & Downloads...` 弹窗 |

## 开发、测试与打包 / Build, Test & Packaging

```powershell
# 运行纯 Rust 单元测试（像素转换、位深、映射、Turbo、LRU 缓存）
cargo test --manifest-path plugin\Cargo.toml --lib

# 构建发布版 YZDepthPro2.aex
cargo build --manifest-path plugin\Cargo.toml --release --lib
Copy-Item plugin\target\release\depth_pro_2.dll plugin\target\release\YZDepthPro2.aex -Force

# 独立验证（不启动 GUI、不影响运行中的 BAE）
<path\to\BAE>\bae-aex-runner.exe describe plugin\target\release\YZDepthPro2.aex
<path\to\BAE>\bae-aex-runner.exe try --discover plugin\target\release\YZDepthPro2.aex

# 生成干净的开源发布包（自动剥离调试符号、重映射路径、排除权重与缓存，并输出 .sha256）
.\scripts\package_release.ps1 -Version "0.1.4"
```

## macOS Apple Silicon (`arm64`) 安装与说明

> **验证状态说明 / Verification Status**
>
> macOS `YZDepthPro2.plugin`（纯 Rust 生成 Classic Carbon `.rsrc` 大端 `PiPL`、`ma64` 入口、ad-hoc 签名）及 POSIX 守护进程传输（`fcntl.flock`、`0o600` 文件 `mmap`、`allow_download` 确认门禁、SHA-256 校验、可取消下载对话框与通知）由 GitHub Actions **`macos-15`** CI 与真实 **BAE 0.2.17 `bae-aex-runner`** 自动化验证。Apple Silicon **真机 MPS 推理性能与 `bfloat16`/`float16` 行为**按 Apple 上游实现适配，目前等待实体 Mac 设备实测反馈。

### 1. 环境要求

- macOS 13+ Apple Silicon（`arm64`）
- [uv](https://docs.astral.sh/uv/)（用于创建隔离的 Python 3.12 环境）

### 2. 安装插件与依赖

```bash
chmod +x scripts/install.sh
./scripts/install.sh --setup-worker
```

或者手动创建 Python 3.12 环境并安装插件：

```bash
cd worker
uv venv --python 3.12
uv pip install --python ./.venv/bin/python3 -r requirements-macos.txt
cd ..
./scripts/install.sh
```

> **Gatekeeper 提示**：发布包采用 ad-hoc 签名（不启用 hardened runtime，与 BAE 自身一致），首次从浏览器下载解压后如提示“无法验证开发者”，可执行：
> `xattr -cr ~/Library/Application\ Support/BAE/Plug-ins/YZDepthPro2/YZDepthPro2.plugin`
> （`scripts/install.sh` 已自动执行该命令。）

### 3. macOS 路径与语言缓存

- 插件目录：`~/Library/Application Support/BAE/Plug-ins/YZDepthPro2/YZDepthPro2.plugin`
- 日志/配置/状态：`~/Library/Application Support/BAE/YZDepthPro2/`（`plugin.log`、`config.json`、`daemon.json`、`daemon.lock`、`models/`；若旧版 `DepthPro2/` 已存在数据则自动沿用，可通过 `YZ_DP2_DATA_DIR` / `DEPTHPRO2_DATA_DIR` 覆盖）
- 语言缓存刷新：切换 BAE 界面语言后，删除 `~/Library/Caches/BAE/aex-plugins.json` 并重启 BAE。
- 从源码打包：`bash scripts/package_macos.sh 0.1.4`（输出 `dist/YZ-Depth-Pro2-v0.1.4-macos-arm64.zip` 与 `.sha256`）。

## 插件市场说明 / Marketplace Notes

BAE 插件市场的 `.baeplugin` 格式仅接收声明式 WGSL 效果、预设、模板与可读 JS 命令，禁止包含 `.aex` / `.dll` / `.exe`。因此本插件以登记类 `ae-plugin` 形式通过 GitHub Release 分发，并通过 BAE 文档 `docs/plugins/market.md` Step 3.4 Issue 表单提交：

- **提交地址 / Submission URL**：<https://github.com/FELIXDAD/BetterEffects/issues/new?template=submit-plugin.yml>
- **本插件发布地址 / Release**：<https://github.com/LEAFCHINA/yz-depth-pro-2/releases>
- **推荐字段 / Fields**：`Kind: ae-plugin`、`Category: 3d-channel`（或 `utility`）、`Platform: Windows / macOS (arm64)`、`License: MIT`（须同时注明 BYO 权重受 Apple `LICENSE_MODEL` 非商业研究许可约束）

## 目录结构 / Layout

- `plugin/`：Rust 插件源码（Windows `build.rs` PE `PiPL` + macOS `macos_pipl.rs` / `gen_macos_rsrc` Carbon `.rsrc`）
- `worker/`：独立 `uv` Python 3.12 推理守护进程（Windows CUDA / macOS MPS & CPU）
- `protocol.md`：TCP + Shared Memory（v1 / v1.1）协议规范
- `Install.bat` / `Uninstall.bat`：Windows 双击一键安装/卸载入口
- `Install.command` / `Uninstall.command`：macOS 双击一键安装/卸载入口
- `scripts/install.ps1` / `scripts/uninstall.ps1` / `scripts/install.sh` / `scripts/uninstall.sh`：Windows / macOS 安装与卸载脚本（托管 `worker/`、默认保留 `models\`）
- `scripts/package_release.ps1` / `scripts/package_macos.sh`：发布 zip 打包脚本（自动排除权重与缓存，并输出 `.sha256`）
- `.github/workflows/build-macos.yml`：macOS `macos-15` 构建、签名、`bae-aex-runner` 冒烟与 `pytest` 工作流

## 日志与排查 / Troubleshooting

- 插件日志：`%LOCALAPPDATA%\BAE\YZDepthPro2\plugin.log`（升级用户若已有旧版 `%LOCALAPPDATA%\BAE\DepthPro2\` 数据则自动沿用，可通过 `YZ_DP2_DATA_DIR` / `DEPTHPRO2_DATA_DIR` 覆盖）
- 守护进程状态：`%LOCALAPPDATA%\BAE\YZDepthPro2\daemon.json`
- 配置文件：`%LOCALAPPDATA%\BAE\YZDepthPro2\config.json`（可通过环境变量 `DEPTHPRO2_WORKER_DIR` 覆盖）
- 模型目录：`%LOCALAPPDATA%\BAE\YZDepthPro2\models\`（可通过环境变量 `DEPTHPRO2_MODEL_DIR` 覆盖）

若守护进程未启动或推理失败，插件不会崩溃，而是将原画面直通输出并将原因写入 `plugin.log` 与宿主提示。
