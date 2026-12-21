# 月屿 · MoonIsle

轻量原生 Windows 灵动岛与桌面小组件（纯 Rust + Direct2D / DirectComposition）。

## 特性
- **月夜唱片内页灵动岛**：自动抓取波点音乐真实专辑封面、高斯模糊全幅背景 + 自适应暗罩、思源宋体 22px 逐字扫光歌词、180Hz 弹簧自适应宽度；
- **防遮挡置顶保活**：无焦点 `HWND_TOPMOST` 轻量保活，可稳稳浮在 MyDockFinder 等顶部栏上方；
- **极简伴生桌面小组件**：共享同一套 Direct2D GPU 引擎，支持拖拽布局、自由增删与小组件画廊；
- **极致轻量**：无 Dock / MenuBar / 任务栏劫持 / 守护进程，单文件常驻低内存。
