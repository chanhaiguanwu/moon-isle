# 月屿 · MoonIsle

轻量原生 Windows 灵动岛与桌面小组件，采用纯 Rust 与 Direct2D / DirectComposition 构建，单文件常驻，无 WebView / Electron 依赖。

## 核心特性

### 多态灵动岛与连续圆角
- **多形态切换**：支持待机小药丸、音乐翅膀态、展开控制卡、双活动气泡与液态颈部过渡，以及全屏自动避让。
- **物理动画与圆角**：采用 180Hz 弹簧动画驱动宽高与气泡分离/合并；全局填充、描边、渐变与位图裁剪使用 smoothing 0.6 连续圆角贝塞尔路径，并按档位预缩放缓存专辑封面。

### 多源媒体与逐字歌词
- **播放源接入**：支持 Windows SMTC 系统媒体控制与波点音乐本地缓存识别，VSync 锁定本地播放时钟并做阻尼漂移修正。
- **多源歌词与封面**：支持波点/酷我逐字歌词、网易云音乐、QQ 音乐与 LRCLIB 歌词匹配及本地缓存，结合 Direct2D 逐字扫光与缓动抬升动画渲染。

### 系统 HUD 与实时活动
- **16 段系统 HUD**：接管音量与亮度显示，支持静音态斜杠图标、瞬时抢占及自动让位。
- **电量与蓝牙监测**：充放电边沿触发横幅与低电量提醒，并监测蓝牙外设电量。
- **输入状态与实用工具**：支持输入法及 CapsLock / NumLock 状态指示、宽胶囊计时器（含预设与暂停/关闭控制），以及窗口最小化飞行收拢动画。

### 启动台与本地 Agent CLI
- **启动台搜索网格**：可通过岛侧卫星按钮、展开卡右上角按钮或 `Alt+Space` 唤起，支持应用检索、最近文件匹配、算式求值、钉选与最近使用排序，并可同步 MyDockFinder 启动台排列。
- **本地 Agent CLI 启动器**：支持扫描并从灵动岛快速唤起本机安装的 `opencode`、`codex`、`claude` 等 CLI 工具。

### 局域网快传与文件暂存架
- **LocalSend 式发现与传输**：基于 `std::net` 实现 UDP 53317 广播发现与 TCP/HTTP 文件传输，支持手机端网页上传、岛面接收确认、紧凑态进度环、完成打开目录以及文件暂存架快捷发送。

### MyDockFinder 感知式共存
- **事件驱动锚定**：通过 `SetWinEventHook` 监听 MyDockFinder 顶栏位置与显隐变化，按需锚定与置顶；无 MyDockFinder 时自动回退为轻量保活置顶，并支持在设置中可选关闭其原生媒体 OSD。

### 伴生桌面小组件与设置面板
- **10 类桌面小组件**：内置数字时钟、玻璃表盘、农历日历、性能监测环、媒体播放卡、AI 额度监控、倒数日、待办清单、备忘录与天气卡片。
- **画廊与布局**：共享同一套 Direct2D GPU 渲染管线，支持小组件画廊自由增删、拖拽布局及统一设置面板配置。

## 下载与运行

- **系统要求**：Windows 10 / 11（x64）
- **直接使用**：前往 GitHub Releases 下载最新版 `moonisle.exe`，双击即可运行（单实例常驻）。
- **默认快捷键**：
  - `Alt+Space`：打开/关闭启动台
  - `Alt+F1`：StageWall 快捷键（可在设置中修改）

## 源码构建

需要 Rust（Edition 2024，MSVC 工具链）与 Windows SDK。

常规构建：

```powershell
cargo build --release
```

脱敏发布构建（避免在二进制中写入本机用户目录与仓库路径）：

```powershell
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=/home --remap-path-prefix=$PWD=/src"
cargo build --release
```

运行测试：

```powershell
cargo test --workspace
```

产物位于 `target\release\moonisle.exe`。

## 架构概览

- `crates/moonisle-core`：配置存储、状态模型、活动优先级状态机、启动台过滤与算式求值、局域网快传状态机、农历与 AI 额度解析。
- `crates/moonisle-win32`：Win32 / WinRT 系统接口封装，涵盖媒体与 SMTC、多源歌词、音量/亮度与全局按键钩子、蓝牙电量、天气定位、输入法状态、窗口最小化监听、MyDockFinder 监听、局域网快传与 Agent CLI 启动器。
- `crates/moonisle-gfx`：Direct3D 11 / Direct2D / DirectWrite / DirectComposition 渲染管线、连续圆角画布、位图缓存、主题与自绘图标。
- `crates/moonisle-app`：主窗口与消息循环、后台工作线程、动作分发、灵动岛、最小化飞行动画、桌面小组件、小组件画廊与设置面板。

## 致谢与协议

- 本项目基于 [MIT License](LICENSE) 开源。
- 界面图标均通过 Direct2D 路径自绘实现，不内置第三方图标字体或图片资源；图标视觉风格参考 [Phosphor Icons](https://phosphoricons.com/)（MIT License）。
- 交互形态与状态分级思路参考了开源社区相关灵动岛与局域网快传项目的设计语言，均以纯 Rust / Win32 独立实现。
