# MacMonitoring

iStat Menus 风格的 macOS 菜单栏系统监控,Rust + [gpui-kit](https://github.com/longbridge/gpui-kit) 实现。

**每个监控项一个独立菜单栏图标**,点击弹出各自专属的 GPUI 面板:

| 菜单栏图标 | 展示 | 点击面板 |
|-----------|------|----------|
| ↑1.04 MB/s ↓82 KB/s | 双行上下行速率(字节单位,与 iStat 一致;三位有效数字、等宽数字、**固定宽度**不随速率抖动 + 双向箭头) | 网络面板:活动接口+IP、吞吐曲线、峰值、每个接口的实时上下行速率 |
| 93° | 最热核心温度 | 传感器面板:风扇/每核 CPU/GPU/内存/SSD 温度明细 + mini bar |
| ▮▮▮▮ 柱状图 | CPU 利用率柱状图 | CPU 面板:负载曲线、每核柱状、进程 CPU 排行、Load Average、Uptime |
| ▬ 填充条 | 内存压力 | 内存面板:Pressure、彩色分块(Wired/Active/Compressed/Free)、Swap、Pages、进程内存排行 |
| ▬ 填充条 | 系统盘占用 | 磁盘面板:容量条、R/W 曲线、进程磁盘排行 |
| ⚡87% | 电量/充电状态 | 传感器面板 |

## 运行

```bash
cargo run --release                 # 直接跑二进制
scripts/build_app.sh                # 打包成 target/MacMonitoring.app(ad-hoc 签名,LSUIElement)
scripts/build_app.sh --install      # …并复制到 /Applications
```

开机自启通过 `SMAppService` 注册登录项(macOS 13+);裸二进制与 .app 均可,推荐用 .app。

## 面板

每个图标弹出的面板都按 iStat Menus 的风格绘制:一块毛玻璃表面,分组之间用细线分隔,
居中的蓝色小标题,紧凑的「标签 / 数值 / 迷你条」行,图表用 canvas 自绘,
底部的图标标签栏可在 CPU / 内存 / 磁盘 / 网络 / 传感器 / 电池之间切换。
界面为中文,**点击面板外部任意位置自动收起**(NSEvent 全局监听,只收其他进程的
鼠标按下事件,所以点面板内部或自己的菜单栏图标不会误收)。

- **CPU**:用户(蓝)/系统(红)堆叠曲线、每核柱状图、进程 CPU 排行、芯片名 + 内存/GPU 占用条、
  Load Average 曲线、Uptime
- **内存**:Pressure 条、App/Wired/Compressed/Cache、彩色堆叠条 + 图例、进程内存排行、Swap、Page In/Out
- **磁盘**:系统盘容量条、R/W 曲线、进程磁盘 I/O 排行、各卷容量
- **网络**:公网 IP + 国旗(ip-api.com,10 分钟刷新)、活动接口 + IPv4/IPv6、上行(红,向上)/下行(蓝,向下)镜像曲线 + 峰值、接口列表(每行右侧显示该接口的实时 ↑TX ↓RX,有流量的接口高亮)、进程网速排行(↑发送 ↓接收,来自 nettop 差值)
- **传感器**:风扇 / CPU(平均 + 最热 4 个,可「Show all」)/ GPU / 内存 / 其它,整机与 CPU 功率
- **电池**:电量与状态、电量曲线、健康度、循环次数、电压/电流/功率/温度

图表为 canvas 自绘的平滑曲线(Argus 式),**鼠标悬停可查看历史**:光标处有竖线和各曲线上的
圆点,旁边浮出读数框,显示该时刻(「N 秒前」)各系列的数值。

**历史回看(iStat 式)**:鼠标一移到面板里的**任意图表**上,面板旁立刻弹出一个独立的大图
窗口(560×330,图表区与小图上下对齐):带 Y 轴刻度、X 轴时间轴、「1 小时 / 24 小时 / 7 天 / 30 天」
切换;在大图里移动鼠标可查看每个时刻的数值;鼠标从大图移到小图上它保持不动,移到别处或切换
到其他应用则关闭,再回到图表上会重新打开。开/关的判定不依赖鼠标进出的事件,而是每 120ms 用
`NSEvent.mouseLocation` 对照小图表区域和大窗口 frame 两个矩形(macOS 悬停弹窗的标准兜底做法),
所以即使某个 mouse-exit 事件没送到、小图还显示着读数,移开也会关。面板内的小图始终是实时数据。数据按 iStat Menus
同样的方式持久化到 SQLite(`~/Library/Application Support/MacMonitoring/history.db`):
每分钟聚合一行,再降采样为 10 分钟(24 小时图)和 1 小时(7 天/30 天图)两档,跨重启可回看,
超过 31 天自动清理。

## 右键菜单与设置

在任意图标上**右键**(或 Ctrl 点击)弹出菜单:六个图标的显示开关(带勾选态)、「设置…」、「退出」。
菜单用原生 `NSMenu`,通过 `NSStatusItem.popUpStatusItemMenu:` 交给系统定位(和其它菜单栏应用一样);
它必须推迟到下一个 run-loop turn、在 gpui 的 `App::update` 之外弹出(它是模态跟踪,期间 gpui 定时器会重入 update);
菜单项点击也不直接改状态,而是排队由轮询任务执行。

「设置…」打开设置窗口:同样的图标开关、开机自启(`SMAppService`,状态以系统为准)、采样间隔
(1/2/3/5 秒)、网络速率单位(字节 KB/s 或比特 Kb/s)、显示公网 IP、点击面板外部自动收起,以及权限说明
(不需要任何额外权限)。所有设置与历史数据存在**同一个 SQLite 文件**的 `config` 表里,不再有 JSON。

面板位置:按图标所在显示器定位,贴在其正下方;图标被 Bartender 收起时,面板挂在菜单栏下方、
鼠标所在位置。

## 实现原理

实现方式对照了 iStat Menus(逆向其 arm64 二进制确认了各传感器使用的系统接口):

| 监控项 | 系统 API |
|--------|----------|
| CPU | `host_processor_info` tick 差值(User/System/Idle 三态 + 每核) |
| GPU | IOKit `IOAccelerator` → `PerformanceStatistics["Device Utilization %"]` |
| 内存 | `host_statistics64`(App/Wired/Active/Compressed/Cache/Swap/PageIns) |
| 网络 | `getifaddrs`(速率 + 每接口 IPv4/IPv6 地址) |
| 磁盘 | IOKit `IOMedia` `Statistics`(whole disk 差值)+ `statfs` 容量 |
| 电池 | IORegistry `AppleSmartBattery`(电量/循环/健康度/V/A/W/剩余时间) |
| 温度/风扇/功率 | SMC `AppleSMCKeysEndpoint` user client,键按 `Te*/Tp*/TCdd/Tg*/TDdd/TM*/TS*` 分类 |
| 进程 | `libproc`(`proc_listallpids` + `proc_pid_rusage` 差值 → CPU%/内存/磁盘 IO);每进程网速用 `nettop` 差值(rusage 无网络计数) |
| 系统 | `getloadavg`/`kern.boottime`(Load Average/Uptime) |

### SMC 协议说明(踩坑记录)

现代 macOS 的 SMC user client 已迁移到 **`AppleSMCKeysEndpoint`** 子服务:

- 打开方式:遍历 `IOServiceMatching("AppleSMC")`,对 `IORegistryEntryGetName` 等于
  `AppleSMCKeysEndpoint` 的条目 `IOServiceOpen`;
- 请求结构体是 80 字节的 `SMCParamStruct`
  (`key, vers, plimit, key_info, result, status, data8, data32, data[32]`),
  `data8` 是命令码:`9`=读 key 元数据、`5`=读值(需带上 key_info)、`8`=按下标取键名;
- 键总数通过 `#KEY` 元键读取;`result==132` 表示键不存在;
- 值类型解码:`flt `=f32,`ui8/ui16/ui32`=大端整数,`sp78/fpe2` 等定点数按
  `有符号大端 / 2^frac` 解析。

其它踩过的坑:

- `proc_pid_rusage` 的 `ri_user_time/ri_system_time` 在 Apple Silicon 上是 **mach 时基 tick(24 MHz)**,不是头文件写的纳秒
  (Intel 上 tick = ns 所以没人发现)。直接当纳秒/微秒用会把进程 CPU% 放大几十倍;要用 `mach_timebase_info` 换算;
- 空闲时不要做只有面板才需要的事:`nettop` 子进程(每进程网速)只在网络面板打开时跑,全进程扫描只在列进程的面板打开时跑,
  进程名按 pid 缓存(`proc_pidpath` 是一次 sysctl);
- 每分钟聚合求平均时不能写死"每分钟 30 个样本":采样 tick 有耗时、应用会重启,实际样本数是 28、29 或 2,
  固定除以 30 会把所有列按 n/30 低估(电池恒为 100% 时最显眼:被记成 6.67%、93.33%…)。要累加样本数再除;
- `if let Some(x) = cell.borrow_mut().take() { … *cell.borrow_mut() = … }` 会 **双重借用 panic**:
  `if let` 条件里的 `RefMut` 临时值活到整个块结束;先把 `take()` 的结果绑定到变量再匹配;
- 状态栏 `NSStatusItem` 按钮的 `sendActionOn:` 里直接 `popUpMenuPositioningItem:` 会在 gpui
  update 内触发模态跟踪 → `RefCell already borrowed`。要 `dispatch2::DispatchQueue::main().exec_async`
  推迟一轮(`dispatch_get_main_queue` 是 C 宏,自己声明 extern 会链接失败),ObjC 对象以裸指针跨闭包传递;
- `popUpMenuPositioningItem:atLocation:inView:` 传 `view = nil` 时 location 是 **AppKit 屏幕坐标**
  (原点在主屏左下),传窗口内坐标会弹到别处或直接返回 NO;
- 状态项的右键菜单不要自己算坐标:`statusItem.menu` 会吞掉按钮的点击(左键面板就没了),标准做法是右键时调用
  `statusItem.popUpStatusItemMenu(menu)`(Swift 里叫 `popUpMenu(_:)`,虽标记弃用但仍是最省事的路),由 AppKit 定位、贴屏幕边缘;
  非弃用的等价写法是 `statusItem.menu = m; button.performClick(nil); statusItem.menu = nil`。它必须在 gpui 的 `App::update` 之外调用;
- `class!(SMAppService)` 在没链接 ServiceManagement.framework 时会 panic,`#[link(name = "ServiceManagement", kind = "framework")]`;

- `sysctl("vm.loadavg")` 的 `struct loadavg` 是 **5 个 int + long fscale**(不是 3+int),
  少一个字段直接 ENOMEM;
- `proc_pidpath` 缓冲区必须是 **1024**(`PROC_PIDPATHINFO_MAXSIZE`),512 返回 ENOMEM,
  且需显式 `#[link(name = "proc")]`,走 libSystem 解析会拿到永远失败的实现;
- `vm.loadavg`/`kern.boottime` 用 raw MIB `sysctl` 更稳;
- IORegistry 返回的 CFDictionary 不支持值查找(hash 回调异常),用枚举匹配;
- gpui 窗口原点 = 窗口**顶边**、相对**目标显示器**左上原点、y 向下;多显示器时必须传
  `display_id`(取 `NSScreen.deviceDescription()["NSScreenNumber"]`),`Display::bounds()` 的原点恒为 (0,0)
  不能用来判断显示器位置;
- gpui 会按元素 id 复用文本状态,id 相同、长度相同的两段文本会串台(如 "CPU"/"GPU"),
  循环生成的行必须带唯一 `.id()`;
- Apple Silicon 的 `CurrentCapacity`/`MaxCapacity` 是百分比,真实容量在 `AppleRawMaxCapacity`。

### 菜单栏图标的渲染(踩坑记录)

所有图形类图标(网络双行速率、CPU 柱状图、内存/磁盘填充条)都用
`NSImage imageWithSize:flipped:drawingHandler:` 创建,即 **由 drawing handler 在显示时绘制**,
并设为 `template`(随菜单栏深浅自动变色):

- **为什么不用位图 rep**:用 `NSBitmapImageRep`(2x 像素)+ 手动 `setSize` 的图片,首帧正常,
  但状态栏在**第一次点击/重排之后会按 rep 的像素尺寸(而非声明的点尺寸)重新测量**,
  等比缩到按钮高度——图标就"缩成一半"。handler 图片的 rep 是 `NSCustomImageRep`,
  没有像素尺寸可被误测,声明多大就画多大,且在 1x/2x 屏上各自按需栅格化,都清晰。
- **为什么不用多行 attributed title**:`NSStatusBarButton` 的 cell 是单行布局,双行文字会被裁掉半行。
- 每次刷新同时 `item.length = 图片宽 + 6`,并 `imageScaling = ScaleNone`,避免被挤压。
- 直接依赖的 `block2` 版本必须与 `objc2-app-kit 0.3` 依赖的一致(**0.6**);
  用 0.5 会因依赖图里有两个 `block2` 而报 `IntoBlock` 不满足的编译错误。

## 调试开关

```bash
MACMON_DUMP_GPU=1 cargo run        # 打印 IOAccelerator PerformanceStatistics 全部键
MACMON_DUMP_SMC=1 cargo run        # 扫描 SMC 温度/风扇/功率键并解码 + 进程采样自检
MACMON_DEBUG=1 cargo run           # SMC/系统调用失败时打印错误码 + 面板关闭原因
MACMON_OPEN=net cargo run          # 启动 2 秒后自动打开指定面板(cpu/mem/disk/net/sensors/battery)
MACMON_FORCE_MOUSE=1 cargo run     # 面板定位强制使用鼠标位置(调试 Bartender 场景)
MACMON_MENU=1 cargo run            # 启动 2 秒后自动弹出网络图标的右键菜单(MACMON_MENU_CANCEL=秒数 自动收起)
MACMON_LOGIN_TEST=1 cargo run      # 注册→查询→注销 开机自启,打印结果后退出
MACMON_HOVER_TEST=1 MACMON_OPEN=net cargo run   # 大图窗口开/关/重开 9 步自检,打印 VERDICT 后退出
MACMON_BATTERY_TEST=150 cargo run  # 连续读 150 次电池(单独读 + 完整采样),统计空读数后退出
MACMON_PROC_TEST=1 cargo run       # 两次采样(间隔 2 秒)打印 CPU 最高的 3 个进程;单核跑满应显示 ≈ 100/核数 %
```

## 已知限制

- **Bartender 等图标管理器**会把新状态项收进隐藏区;从 Bartender 里拖出常驻后,
  面板会精确锚定在图标下方(应用每 2s 刷新一次图标位置)。菜单栏放不下时
  macOS 会隐藏部分图标,同样可在 Bartender 中管理。
- 温度/功率键名因芯片而异,分类规则在 `src/sensors/mod.rs` 的 `classify`,
  可按机型扩展;未知 T 键归入 OTHER 组照常显示。
- 面板中的小图为应用运行期间的实时数据(约 8 分钟窗口),更久的历史看悬停弹出的大图窗口。
- 用 Ice / Bartender 等菜单栏管理器时,新图标默认会进隐藏区;在管理器里把需要的图标设为常驻即可。

## 代码结构

```
src/
├── main.rs            # gpui 应用引导、采样循环、面板/大图窗口/设置窗口的开关与定位、右键菜单
├── status_item.rs     # 多 NSStatusItem(handler 绘制的模板图 / 文本图标)+ 左右键转发 + 面板锚点计算
├── spark.rs           # 纯 Rust RGBA 光栅化(柱状图/填充条)
├── panel.rs           # 六个 GPUI 面板(CPU/内存/磁盘/网络/传感器/电池)+ 自绘图表 + 大图历史窗口
├── history.rs         # 实时序列 + SQLite 持久化(1 分钟 / 10 分钟 / 1 小时三档聚合)
├── settings.rs        # 设置模型、config 表读写、SMAppService 登录项
├── settings_ui.rs     # 设置窗口
└── sensors/
    ├── mod.rs         # 统一采样器 + SMC 键分类
    ├── cpu.rs         # 利用率/loadavg/uptime
    ├── memory.rs      # 内存/pages/swap
    ├── network.rs     # 速率/接口地址
    ├── gpu.rs         # IOAccelerator
    ├── disk.rs        # IOMedia/statfs
    ├── battery.rs     # AppleSmartBattery
    ├── processes.rs   # libproc 进程排行
    ├── smc.rs         # AppleSMCKeysEndpoint 协议实现
    └── iokit.rs       # IOKit/CF 最小 FFI
```

## License

MIT
