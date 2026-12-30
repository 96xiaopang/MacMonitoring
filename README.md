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

已编译版本见 [Releases](https://github.com/96xiaopang/MacMonitoring/releases):下载
`MacMonitoring-<版本>-macos-arm64.dmg`(Apple Silicon)或 `MacMonitoring-<版本>-macos-x86_64.dmg`(Intel),
打开后把 `MacMonitoring.app` 拖进「Applications」。应用是 ad-hoc 签名
(没有 Apple 开发者证书),首次打开前在终端执行一次
`xattr -dr com.apple.quarantine /Applications/MacMonitoring.app` 去掉隔离标记;或者双击被拦下后,
在「系统设置 → 隐私与安全性」里点「仍要打开」。

从源码:

```bash
cargo run --release                 # 直接跑裸二进制(调试用;系统对它只显示通用图标)
scripts/build_app.sh                # 打包成 target/MacMonitoring.app(ad-hoc 签名,LSUIElement,带图标)
scripts/build_app.sh --install      # …并复制到 /Applications
```

日常使用请跑 `.app`(`open -a MacMonitoring`):应用图标、登录项、活动监视器里的图标都只认 bundle,
裸可执行文件在系统眼里永远是一个通用 exec 图标。开机自启通过 `SMAppService` 注册登录项(macOS 13+),
注册的就是 .app 本身。

## 图标

`assets/AppIcon.png` 是 1024×1024 的图标母版:按 macOS 规范由一块 824×824 的圆角方块(连续曲率圆角,
与系统图标同一形状)+ 四周留白 + 底部投影组成。`scripts/make_icon.sh` 把它缩成 16…1024 共十个尺寸,
用 `iconutil` 合成 `AppIcon.icns`;`build_app.sh` 每次打包都会自动调用,写进 `.app` 的 `Resources/`
并在 `Info.plist` 登记 `CFBundleIconFile`。

<img src="assets/AppIcon.png" width="128" alt="MacMonitoring 应用图标">

换图只需替换母版:主图要正方形满幅(不要自带圆角/留白/文字),重新合成一次即可:

```bash
swift scripts/icon/mask.swift /tmp/mask.png 4      # 连续圆角蒙版(SwiftUI .continuous)
python3 scripts/icon/compose.py 主图.png /tmp/mask.png assets/AppIcon.png /tmp   # 合成母版,预览图落在 /tmp
```

## 发布

用 GitHub Actions 在云端打 **arm64 和 Intel(x86_64)** 两个包,直接挂到 Release 上。流程里**没有任何
`upload-artifact` / `download-artifact` / cache**——占 Actions storage 的正是 artifacts 和 cache;
`gh release upload` 上传的 Release 附件不是 artifact,不计入 storage。

```bash
# 1. 改 Cargo.toml 的 version,提交并推送
# 2. 打一个与版本号一致的 tag 并推送
git tag -a v0.0.1 -m "MacMonitoring 0.0.1" && git push origin v0.0.1
```

工作流 `.github/workflows/release.yml`:`prepare` 校验 tag 与 `Cargo.toml` 一致并建一个 Draft release →
两个架构并行构建(`macos-15` / `macos-15-intel`),各自用 `scripts/package_app.sh` 打包后直接
`gh release upload` → 全部成功后 `publish` 把 SHA-256 追加进发行说明并正式发布(任一架构失败就保持 Draft,
不会发出半成品)。在 Actions 页面手动触发(`workflow_dispatch`)只刷新 Draft 里的附件,不自动发布。

打包按 GPUI Kit 官方的 [Packaging 指南](https://gpui-kit.com/zh-CN/docs/packaging)做(`scripts/package_app.sh`):
组装 `.app` → `plutil -lint` 与 `codesign --verify --deep --strict` → 把 `.app` 连同指向 `/Applications` 的链接
放进暂存目录,`hdiutil create -format UDZO` 做成 `.dmg`(另附同名 `.zip` 供手动解压)→ 挂载后核对架构、
签名与链接 → 生成 SHA-256。签名是 ad-hoc 的(免费,不需要开发者账号):指南要求面向公众分发时使用
Developer ID 签名并公证,那需要 Apple Developer Program($99/年),所以用户首次打开前要执行一次
`xattr -dr com.apple.quarantine`(或在「系统设置 → 隐私与安全性」里点「仍要打开」)。

版本号只写在 `Cargo.toml` 里,`Info.plist` 从它读取;发行说明正文在 `scripts/release_notes.sh`。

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
- **传感器**:风扇 / CPU(平均 + 最热 4 个,可「显示全部」)/ GPU / 内存 / 其它,整机与 CPU 功率
- **电池**:电量与状态、电量曲线、健康度、循环次数、电压/电流/功率/温度

| CPU | 内存 |
|:--:|:--:|
| <img src="docs/screenshots/cpu.png" alt="CPU 面板"> | <img src="docs/screenshots/memory.png" alt="内存面板"> |

| 磁盘 | 网络 |
|:--:|:--:|
| <img src="docs/screenshots/disk.png" alt="磁盘面板"> | <img src="docs/screenshots/network.png" alt="网络面板"> |

| 传感器 | 电池 |
|:--:|:--:|
| <img src="docs/screenshots/sensors.png" alt="传感器面板"> | <img src="docs/screenshots/battery.png" alt="电池面板"> |

图表为 canvas 自绘的平滑曲线(Argus 式),**鼠标悬停可查看历史**:光标处有竖线和各曲线上的
圆点,旁边浮出读数框,显示该时刻(「N 秒前」)各系列的数值。

**历史回看(iStat 式)**:鼠标一移到面板里的**任意图表**上,面板旁立刻弹出一个独立的大图
窗口(560×330,图表区与小图上下对齐):带 Y 轴刻度、X 轴时间轴、「1 小时 / 24 小时 / 7 天 / 30 天」
切换;在大图里移动鼠标可查看每个时刻的数值;鼠标从大图移到小图上它保持不动,移到别处或切换
到其他应用则关闭,再回到图表上会重新打开。开/关的判定不依赖鼠标进出的事件,而是每 120ms 用
`NSEvent.mouseLocation` 对照小图表区域和大窗口 frame 两个矩形(macOS 悬停弹窗的标准兜底做法),
所以即使某个 mouse-exit 事件没送到、小图还显示着读数,移开也会关。面板内的小图始终是实时数据。历史数据按 iStat Menus 实测出来的方式存(`~/Library/Application Support/MacMonitoring/history.db`):
**四档各一张表、固定约 600 个点、每个点是该时段内的一次真实采样(瞬时值,不是平均值)**——
`hist_1h` 每 6 秒一格、`hist_24h` 每 144 秒、`hist_7d` 每 1008 秒、`hist_30d` 每 4320 秒;
应用没运行的时间格留空(图上就是缺口,不连线),所以 24 小时/7 天/30 天图和 iStat 一样是密集的
尖峰而不是平滑的平均曲线。大图不平滑绘制(NaN 处断开),孤立的一个采样画成从基线起的细柱。
跨重启可回看,每档只保留自己窗口内的 600 格。

<img src="docs/screenshots/history.png" alt="鼠标悬停在传感器面板(右)的 CPU 图表上,旁边弹出的大图历史窗口(左):Y 轴刻度、时间轴、1 小时 / 24 小时 / 7 天 / 30 天切换,图表区与小图上下对齐">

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

## 架构(对照 gpui-kit 文档)

按 gpui-kit 的[编码指南](https://gpui-kit.com/zh-CN/docs/coding-guides)、
[Entity](https://gpui-kit.com/zh-CN/docs/entity)、[Task](https://gpui-kit.com/zh-CN/docs/task)、
[Render](https://gpui-kit.com/zh-CN/docs/render)、[Window](https://gpui-kit.com/zh-CN/docs/window)
与 [FPS/空闲开销](https://gpui-kit.com/zh-CN/docs/fps) 整理:

- **状态收敛在应用模型里**:`AppState`(app.rs)字段全部私有,对外只有方法(开/关面板、切换图标、
  设置、轮询…)。`main.rs` 只剩引导,`diag.rs` 放环境变量自检。窗口数据(`Entity<Panel>`、
  `Entity<HistoryWindow>`、`Entity<SettingsView>`)由模型持有强句柄。
- **长驻任务由所有者持有**:采样循环、轮询循环、公网 IP 查询的 `Task` 句柄都存在 `AppState.tasks`,
  不再 `detach`(文档:长驻工作应由所有者保存句柄,丢弃即取消;仅一次性任务才 detach)。
- **空闲不轮询**:**用通道唤醒**——采样循环 `select(2s 定时器, 唤醒通道)`,面板一打开立即
  `kick_sampler()` 并在 0.5s 后再补一拍(进程速率需要两次 nettop 差分);轮询循环有面板时 120ms,
  没有面板时睡 2s(菜单请求、面板打开也会通过通道立即唤醒)。前台应用切换检查只在有面板时做。
  空闲实测 `top` 约 0.2~0.5%(单核),之前 ~0.8~1.5%。
- **刷新用 `cx.notify()` 而不是 `window.refresh()`**:每次采样后对打开面板/大图窗口各自的 Entity
  `notify`(文档:`notify` 标记该视图脏,`refresh` 是整个窗口);设置窗口的开关也改成了 `cx.notify()`。
- **图表悬停走 Entity 上下文**:`chart()` 是 `fn chart<C: Render + HoverHost>` 泛型,鼠标移动/离开
  用 `cx.listener` 改所属 Entity 的悬停状态并 `cx.notify()`,不再共享匿名 `Rc<RefCell>` + `window.refresh()`。
  canvas 里记录图表矩形只在 bounds 变化时写入(paint 阶段不做无谓的状态修改)。
- **调色板集中**:所有颜色来自 `Palette::for_appearance(dark)`(设置窗口也不例外),不在各处散写 hex。
- **慢速传感器节流**:SMC 温度/风扇/功率/GPU 一次采样要 ~17ms(每个 key 一次 IOKit 调用);空闲时每 3 拍
  (≈6s)读一次,中间复用上次值,面板打开时每拍都读。nettop(子进程)与全进程扫描只在对应面板打开时运行,
  进程名按 pid 缓存(`proc_pidpath` 是一次 sysctl)。
- **右键菜单**:原生 `NSMenu` 经 `NSStatusItem.popUpStatusItemMenu:` 由系统定位;菜单项回调在 AppKit 的
  模态跟踪里运行、不在 gpui update 中,所以只把请求入队并唤醒轮询任务,由它在 `App::update` 里执行。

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
- iStat Menus 的四档历史表(`hour_/day_/week_/month_*`)实测粒度:6s / 144s / 1008s / 4320s 一格(各 ~600 格),
  存的是瞬时采样不是桶平均;画的时候空槽=缺口。之前我们用 1 分钟/10 分钟/1 小时**平均**桶,曲线看着像一条光滑的平均线,
  7 天/30 天只有一百多个点——现在按它的栅格存/画;
- 历史聚合的慢速列(温度/功率/风扇)在"还没有读数"时不能写 0 凑数:新进程刚启动的头几拍若还没读过 SMC,
  写进的 0 会把那一分钟的平均值拉到 0~20°C(图上就是凹到 0 的尖谷)。按列计数、未知列不计入平均,
  整分钟都未知则沿用上一桶数值;采样器第一拍必读 SMC,且某拍 SMC 全部失败时保留上次读数不覆盖;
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
MACMON_MENU_ACTION=settings cargo run   # 不走菜单,直接把一个菜单请求入队(settings / toggle:mem / quit)
MACMON_LOGIN_TEST=1 cargo run      # 注册→查询→注销 开机自启,打印结果后退出
MACMON_HOVER_TEST=1 MACMON_OPEN=net cargo run   # 大图窗口开/关/重开 9 步自检,打印 VERDICT 后退出
MACMON_BATTERY_TEST=150 cargo run  # 连续读 150 次电池(单独读 + 完整采样),统计空读数后退出
MACMON_PROC_TEST=1 cargo run       # 两次采样(间隔 2 秒)打印 CPU 最高的 3 个进程;单核跑满应显示 ≈ 100/核数 %
```

## 已知限制

- **Bartender 等图标管理器**会把新状态项收进隐藏区;从 Bartender 里拖出常驻后,
  面板会精确锚定在图标下方(应用每 2s 刷新一次图标位置)。菜单栏放不下时
  macOS 会隐藏部分图标,同样可在 Bartender 中管理。
  注意 Bartender 按「应用身份」记住每个图标的显示规则:直接运行裸二进制时记为 `MacMonitoring`,
  装成 .app 后变成 `com.macmonitoring.app`,对它来说是一套全新图标,会重新收进隐藏区,
  需要在 Bartender 里再拖出一次(之后它会记住)。
- 温度/功率键名因芯片而异,分类规则在 `src/sensors/mod.rs` 的 `classify`,
  可按机型扩展;未知 T 键归入 OTHER 组照常显示。
- 面板中的小图为应用运行期间的实时数据(约 8 分钟窗口),更久的历史看悬停弹出的大图窗口。
- 用 Ice / Bartender 等菜单栏管理器时,新图标默认会进隐藏区;在管理器里把需要的图标设为常驻即可。

## 代码结构

```
assets/AppIcon.png     # 应用图标母版(1024:824 圆角方块 + 投影),make_icon.sh 据此生成 icns
docs/screenshots/     # README 用的界面截图(六个面板 + 历史大图窗口)
.github/workflows/
└── release.yml        # Actions 发布:arm64 + Intel 构建,直传 Release(无 artifacts/cache)
scripts/
├── build_app.sh       # 本地:cargo build → package_app.sh;--install 装到 /Applications
├── package_app.sh     # 任意架构的二进制 → MacMonitoring.app + dmg + zip + sha256(按官方 Packaging 指南)
├── release_notes.sh   # Release 发行说明正文
├── make_icon.sh       # 母版 → AppIcon.icns(sips + iconutil)
└── icon/              # 重新合成母版的工具(mask.swift 连续圆角蒙版 / compose.py 合成)
src/
├── main.rs            # 仅进程引导:无界面自检 → gpui application().run(AppState::start)
├── app.rs             # 应用模型 AppState:信息所有状态(历史/状态栏项/面板/大图/设置窗口)+ 全部操作
│                      #   采样循环与轮询循环由它持有(Task 句柄), 用通道唤醒; tick 用 cx.notify()
├── diag.rs            # MACMON_* 环境变量诊断与自检(无鼠标驱动界面/传感器自检/dump)
├── status_item.rs     # 多 NSStatusItem(handler 绘制的模板图 / 文本图标)+ 左右键转发 + 面板锚点计算
├── spark.rs           # 纯 Rust RGBA 光栅化(柱状图/填充条)
├── panel.rs           # 六个 GPUI 面板(CPU/内存/磁盘/网络/传感器/电池)+ 自绘图表 + 大图历史窗口
├── history.rs         # 实时序列 + SQLite 持久化(iStat 式四档时间栅格:6s/144s/1008s/4320s,每格一条采样)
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
