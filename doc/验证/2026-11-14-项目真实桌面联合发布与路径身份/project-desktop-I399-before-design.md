# Agent Dock 技术实现方案

> 文档类型：技术设计
>
> 文档状态：固定实施方案。外部工具版本、路径和协议证据按第 20.2 节管理；未取得证据的适配器只能执行只读发现，不能写入或宣称已支持。
>
> 适用范围：Agent Dock 全部开发内容
>
> 参考项目：[cc-switch](https://github.com/farion1231/cc-switch)
>
> 说明：本方案定义 Agent Dock 的技术架构、数据结构和实现规范。实施时按本文规定的模块边界与现有工程衔接。

功能范围及唯一验收入口见[需求规格说明书](需求开发.md#9-验收与需求追踪)，统一术语和维护约定见其第 1.2、1.3 节，执行与交付要求见[开发目标](goal.md)。本文规定技术架构、数据结构和实施规则，实现进度及验证结果由交付记录管理。第 22 章定义通用类型、状态、错误码、命令和默认值，第 5～22 章定义具体用例的接口与执行规则。实现者不得自行猜测未定义的行为；外部事实未经核实一律按 `unverified` 处理，不阻塞通用代码编译，但不得开启对应写入能力。

主要章节：[架构](#3-总体架构) · [数据目录](#4-数据目录与启动流程) · [数据库](#5-sqlite-数据库设计) · [工具适配](#8-工具配置适配器) · [安全发布](#9-provider-切换与安全写入) · [运行模式](#10-工具运行模式) · [路由](#11-本地路由实现) · [资源同步](#12-资源同步与项目配置) · [会话与用量](#13-会话管理与用量统计) · [前后端契约](#14-tauri-命令与前端通信) · [测试](#17-测试方案) · [待决事项](#202-待明确事项)。

### 参考依据

架构设计参考 `cc-switch` 提交 [`51ac86f1c59abfefabadebd05ec5a5415b8ad72c`](https://github.com/farion1231/cc-switch/commit/51ac86f1c59abfefabadebd05ec5a5415b8ad72c)。借鉴范围仅包括按工具区分能力、模式控制器与操作状态、配置文件增量补丁、按工具串行切换锁、Provider 路由与熔断、数据库备份以及固定夹具测试组织；不直接继承其数据目录、工具版本、认证方式或协议兼容结论。所有外部事实仍须按 D01～D17 提供对应版本和来源证据。

## 1. 目标与设计原则

Agent Dock 是一个桌面应用，用于集中管理 Claude Code、Claude Desktop、Codex、Gemini CLI、Grok Build、OpenCode、OpenClaw、Hermes、Pi 和 MiniMax Code 的 Provider、MCP、Prompt、Skills、项目配置、路由、会话和用量数据。

设计原则如下：

1. 首先保证配置文件不丢失、不损坏，并且能够恢复。
2. SQLite 作为应用配置和业务数据的唯一主存储。
3. 工具配置文件只作为运行时投影，Provider 切换只修改连接相关字段。
4. Agent Dock 自身不生成 `settings.json`、Provider JSON、路由 JSON、运行状态 JSON 等文本配置文件。
5. Agent Dock 管理的 API Key、OAuth Access Token 和 Refresh Token 仅通过系统密钥链持久化；工具原生认证投影及含凭据原文件的加密备份遵循第 19 章。
6. 本地路由集成在 Tauri 进程内，不部署独立后台服务。
7. 适配器保持静态注册，优先选择容易调试、容易测试的实现。
8. 按功能边界完成 Provider、配置安全写入、路由、聚合、会话和同步能力。

## 2. 技术方案概述

### 2.1 存储与凭据

应用数据固定保存于 `<程序目录>/config`，SQLite 是应用配置和业务数据的唯一主存储。Provider、工具绑定、MCP、Prompt、Skills 元数据、项目快照、路由参数、用量和待完成操作（pending）统一进入 `config.db`。API Key 和 OAuth 凭据保存于系统密钥链，数据库只保存引用。

Provider 使用全局实体，公共连接字段独立存储，工具专属非敏感配置保存于绑定表。MCP、Prompt 和 Skills 通过独立绑定表关联工具。模型价格由默认价格表和 Provider 覆盖价共同确定，费用统一使用整数纳美元。路由和会话共用用量明细、持久去重映射及日汇总。

### 2.2 工具配置与恢复

每个工具使用独立配置适配器，只更新受管字段，保留插件、Hooks、权限、MCP 和未知配置。写入流程为：锁定工具和规范化目标路径、读取并计算哈希、生成补丁、登记完整待完成操作及预期恢复路径、校验恢复点、写入同目录临时文件并刷新、再次核对原文件、逐文件原子发布并读回、提交数据库状态及操作结果。多文件操作不是跨文件原子事务，须通过待完成操作恢复部分发布；发布前与发布后失败分别处理，见第 9 章。

### 2.3 后端与路由

后端使用 Tauri 命令（Command）→ 应用服务（Application Service）→ 数据仓储（Repository）分层。协议与工具适配器使用静态 Rust 实现。本地路由使用 Axum，与桌面应用运行于同一进程，支持 Direct、Routing 和 Aggregation 三种模式；路由选择、协议转换、流式转发、故障转移、熔断及用量统计由独立模块负责。余额查询使用统一接口。

## 3. 总体架构

```mermaid
flowchart TD
    UI[React + TypeScript 页面]
    Store[Zustand 状态]
    API[src/api.ts 类型化 API]
    IPC[Tauri invoke / Events]
    Command[Tauri Command]
    Service[Application Service]
    Domain[Domain Model]
    Repo[SQLite Repository]
    Keychain[系统密钥链]
    Adapter[Tool Config Adapter]
    Writer[Atomic File Writer]
    Router[Local Router]
    Protocol[Protocol Adapter]
    ConfigFile[工具配置文件]
    DB[(config/config.db)]
    UI --> Store
    UI --> API
    Store --> API
    API --> IPC
    IPC --> Command
    Command --> Service
    Service --> Domain
    Service --> Repo
    Repo --> DB
    Service --> Keychain
    Service --> Adapter
    Service --> Router
    Service --> Writer
    Writer --> ConfigFile
    Router --> Protocol
    Router --> Repo
```

图中箭头表示逻辑调用或数据访问方向，不表示完整 Rust 模块引用；Writer 和 Keychain 属于 Platform 封装。适配器只返回配置补丁，应用服务协调备份、待完成记录、安全发布和数据库提交。

后端依赖方向固定为：

```text
Command → Application Service → Domain / Repository / Platform
                                      ↓
                         Tool Adapter / Router / Keychain
```

约束：

- Command 层不能直接访问文件系统、SQLite 或密钥链。
- Domain 层不能依赖 Tauri 类型。
- Repository 只负责数据库读写，不生成业务决策。
- Platform 层封装路径、文件、进程、密钥链和系统差异。
- 工具适配器只负责工具配置格式和字段映射。
- 协议适配器（`ProtocolAdapter`）只负责协议转换，不直接修改工具配置。

Rust 目标模块目录结构：

```text
src-tauri/src/
├── commands/
│   ├── app.rs
│   ├── provider.rs
│   ├── tool.rs
│   ├── routing.rs
│   ├── mcp.rs
│   ├── prompt.rs
│   ├── skill.rs
│   ├── session.rs
│   └── usage.rs
├── application/
│   ├── provider_service.rs
│   ├── tool_service.rs
│   ├── routing_service.rs
│   ├── mcp_service.rs
│   ├── prompt_service.rs
│   └── skill_service.rs
├── domain/
│   ├── provider.rs
│   ├── tool.rs
│   ├── routing.rs
│   ├── credential.rs
│   ├── session.rs
│   └── usage.rs
├── repository/
│   ├── database.rs
│   ├── provider_repository.rs
│   ├── routing_repository.rs
│   ├── session_repository.rs
│   └── usage_repository.rs
├── config/
│   ├── claude.rs
│   ├── codex.rs
│   ├── gemini.rs
│   ├── grok.rs
│   ├── coexist.rs
│   └── patch.rs
├── platform/
│   ├── paths.rs
│   ├── filesystem.rs
│   ├── keychain.rs
│   └── process.rs
├── operation/
│   ├── pending.rs
│   ├── publish.rs
│   └── recovery.rs
├── backup/
│   ├── envelope.rs
│   ├── storage.rs
│   └── retention.rs
├── router/
│   ├── server.rs
│   ├── request.rs
│   ├── response.rs
│   ├── provider_router.rs
│   ├── failover.rs
│   ├── circuit_breaker.rs
│   └── protocols/
├── sync/
│   ├── snapshot.rs
│   ├── webdav.rs
│   └── s3.rs
├── session/
│   ├── scanner.rs
│   ├── parser.rs
│   └── dedup.rs
├── contracts/
│   └── tools/
├── lib.rs                  # Tauri Builder、Command 注册和应用状态组装
└── main.rs
```

数据库迁移文件统一放在 `src-tauri/migrations/`，由 Repository 的数据库初始化流程加载。

## 4. 数据目录与启动流程

### 4.1 配置文件管理原则

Agent Dock 自身只保留一个结构化配置文件：`config/config.db`。Provider、MCP、Prompt、Skills 元数据、项目快照、路由参数、运行状态、备份索引和 pending 操作全部进入 SQLite，不再额外生成以下文件：

- `settings.json`、`app-config.json`、`runtime-state.json`。
- `providers.json`、`mcp.json`、`routing.json`、`projects.json`。
- `*_auth.json`、`*_oauth_auth.json` 和其他认证文本文件。
- 用于保存数据库表镜像的 YAML、TOML、CSV 或 Markdown 配置文件。

仍然存在的文本或实体文件只限于以下几类：

| 文件类型 | 是否由 Agent Dock 维护 | 原因 |
| --- | --- | --- |
| Claude Code、Codex 等工具原生配置 | 是，作为投影更新 | 目标工具必须从自己的路径读取配置 |
| `config/skills/` 下的 Skill 实体文件 | 是 | 工具需要读取实际 Skill 文件 |
| Prompt 原生文件，如 `CLAUDE.md` | 是，作为投影更新 | 工具通过约定文件加载 Prompt |
| `backups/` | 是 | 保留原始配置和数据库恢复点 |
| `locks/` | 是（运行时） | 保存实例锁和目标锁句柄对应的锁文件，不保存业务数据 |
| `logs/` | 是 | 持续追加日志不适合写入 SQLite |
| `sessions/` | 只缓存外部原始会话 | 会话原文可能很大，且需要保留原始格式 |
| `sync/outgoing/` | 是，作为有界同步归档缓存 | 保存操作绑定的非敏感快照载荷以供中断恢复；格式、归属及限额按 §16.6 / I29，不作为运行配置读取 |
| `sync/incoming/` | 是，作为有界导入资源暂存 | 仅保存经过内容检查、与 SQLite 操作清单绑定的 Skill 字节；按 I39 在首次实际暂存时创建，不保存完整业务配置或凭据，不作为生效 Skill 读取 |
| `cli/staging/` | 是，作为有界CLI官方载荷暂存 | I70仅保存与SQLite operations不可变清单绑定的下载二进制，不保存业务配置、凭据或执行脚本；暂存ready不代表已安装，不修改PATH或现有安装 |

除上述文件外，不创建应用级文本配置。工具模式、路由恢复意图、监听端口和最后一次写入结果从 `config.db` 读取；目录由 `AppPaths` 固定推导，进程是否正在监听以当前运行时状态为准。

SQLite 在 WAL 模式下可生成 `config.db-wal`、`config.db-shm`，它们属于数据库运行辅助文件，不是独立应用配置。用户主动生成的脱敏导出文件也不作为应用运行配置读取。

### 4.2 数据目录结构

生产环境只允许使用程序所在目录下的 `config`：

```text
<程序目录>/
├── agent-dock.exe
└── config/
    ├── config.db          # 唯一的应用配置和业务数据库
    ├── backups/
    │   ├── database/
    │   ├── live-first-write/
    │   └── encrypted/        # 加密工具恢复点，只含 ADBK 信封
    ├── locks/                # 运行时锁文件，不是配置数据
    ├── webview/              # I355 Windows WebView 本地缓存，不作为业务主存储
    ├── logs/
    ├── skills/
    ├── sync/
    │   ├── outgoing/         # 操作绑定的有界归档与同目录临时文件
    │   └── incoming/         # 操作 UUID / 文件身份哈希.resource，I39 首次使用时创建
    └── sessions/
```

规则：

- 不使用 `%APPDATA%`、`%LOCALAPPDATA%`、`~/.agent-dock` 或其他隐藏目录。
- 不在 `config` 根目录生成其他应用级 JSON、TOML、YAML 或 INI 配置文件。
- 不提供用户自定义数据目录和自动回退目录。
- 首次启动自动创建全部子目录。
- 程序目录或 `config` 不可写时直接提示用户移动程序后重试。
- 升级时只替换程序文件，不删除或重建 `config`。
- 所有路径由 `AppPaths` 统一生成，业务代码不能直接拼接路径。

### 4.3 路径解析（AppPaths）

```rust
pub struct AppPaths {
    pub executable_dir: PathBuf,
    pub config_dir: PathBuf,
    pub database_path: PathBuf,
    pub database_backup_dir: PathBuf,
    pub live_backup_dir: PathBuf,
    pub log_dir: PathBuf,
    pub skills_dir: PathBuf,
    pub sessions_dir: PathBuf,
}
```

生产环境调用 `AppPaths::from_current_executable()`。测试使用 `AppPaths::from_root(temp_dir)` 注入临时目录，但不能把该能力暴露给用户设置。

### 4.4 启动流程

```text
解析可执行文件路径
  → 创建 config 子目录
  → 检查目录读写权限
  → 获取该 config 目录的跨进程独占写锁
  → 打开 SQLite
  → 设置 SQLite PRAGMA
  → 检查数据库版本，需要升级时备份并执行迁移
  → 协调 credential_pending_operations（密钥链不可用则限制相关写入）
  → 恢复 pending_operations
  → 检查工具配置文件快照
  → 从 config.db 恢复路由意图并重新确认实际监听状态
  → 启动 Tauri 窗口
```

启动失败必须区分：

- 目录不可写：提示移动程序目录。
- 数据库损坏：提示选择数据库备份恢复。
- 数据库版本过高：提示升级程序。
- 密钥链不可用：允许打开只读界面，但禁止保存敏感配置。
- 待完成操作无法安全恢复：保留当前目标文件、恢复依据和记录，提示冲突范围；不继续覆盖外部内容。

错误提示和数据库恢复操作必须能通过不依赖正常业务数据库的入口呈现，不能因“尚未启动主窗口”而无法反馈错误。I23 已决议：主库不可读时仅扫描固定 `config/backups/database/<uuid-v4>.db` 候选，拒绝符号链接、辅助文件、非 UUID 文件名和无法通过 `integrity_check`、`user_version=5/6/7`、目标表集合校验的文件；候选的哈希、大小和文件元数据直接从文件读取，不依赖损坏主库的索引。恢复命令只能在业务数据库未成功打开时执行，输入固定为 `{ operation_id, backup_id, target: "primary_database", confirm }`，并通过独立 `config/recovery/database-recovery.json` 保存跨重启恢复意图。恢复先将候选复制到 `config/recovery/stage/<operation_id>.db`，刷新并再次校验，然后把当前 `config/config.db` 及其 `-wal`、`-shm`、`-journal` 辅助文件移入 `config/recovery/quarantine/<operation_id>/`，最后发布暂存文件；原库始终保留在隔离目录，候选源文件不删除。启动时在取得实例锁后先处理该意图：目标哈希已匹配则补记完成并清理暂存，目标缺失且暂存匹配则继续发布，目标和暂存均不匹配则停止并保留现场；发布失败只允许从隔离目录恢复原库，不覆盖外部新文件。恢复完成只返回“需要重启”，不在当前进程重新打开连接；恢复意图文件在完成状态保留校验摘要，下一次成功启动后再清理。第二个实例不能取得写锁时，只允许只读打开或聚焦已运行实例，不得迁移、恢复或发布配置；锁和权限按第 22.8 节执行。锁通过 OS 句柄持有，进程退出由系统释放，不能仅凭 PID 文件或进程名称判定占用。不同程序副本也可能指向同一工具原生文件，相关目标还需按第 9.5 节协调。

I353 便携发布目录隔离合同（2026-10-28，T1/T5，编码前登记）：Windows/Unix 打包入口复用 Node 构建环境下同一脚本，参数和既有 npm 入口保持。输入为 release 可执行文件与目标目录；目标必须尚不存在，包括空目录、符号链接、已有发布包和运行中配置目录均拒绝，不能复用后再声称 containsCredentials=false。检查源为普通可读文件及输出祖先无链接；在独占创建的新目录写入 `.incomplete` 标记，只创建空 `config`，不采集本机数据库/配置/密钥链。

可执行文件先以排他临时文件复制，核对复制前后源句柄身份/大小/时间与复制哈希并 fsync，再在新目录内重命名发布；README 和清单也临时写入并刷新。完成前核对目录只含预期文件、config 为空，清单 SHA-256 与产物一致后移除 `.incomplete` 才输出成功。失败返回非零并保留带标记的隔离目录，不递归删除任何已有或运行目录，不生成可误认完成的成功提示。该流程保证不覆盖既有目录及不夹带历史配置，不承诺整个发布目录跨文件原子可见，也不消除不协作外部进程的目录替换竞态；应用配置安全写入仍按第 9 章独立处理。脚本只用于全新发布，不提供升级现有安装/同步目录的能力。

测试使用明确标记的临时二进制夹具检查隔离/拒绝/错误处理；真实 Windows release 另行构建和核对，不能以脚本夹具证明可启动。Windows WebView2、Linux WebKitGTK、macOS 签名/权限与原生运行依赖按 D01 分别验收；不在无证据时宣称三平台产物已可用。

I354 主窗口关闭权限合同（2026-10-28，T1/R10）：Tauri 2.12.3 的前端 `onCloseRequested` 在守卫允许时调用 `Window.destroy`；主窗口 capability 必须同时允许 close 与 destroy。授权范围仍仅为 main；关闭先由既有草稿/CLI/路由守卫处理、执行 prepareClose，再由第二次关闭事件销毁窗口。本次只补齐 SDK 所需权限，不改变强制退出条件，不以无活动路由的退出证明原生接管恢复。验收必须使用修复后实际构建，触发关闭后观察进程结束，不能以 close 请求返回成功代替。

局部验证：修复后 Windows release/独立便携包真实启动，草稿关闭取消保留修改、确认后进程结束；同目录重启未保存值未提交，无草稿关闭也正常结束。最终发布目录保持空 config，复制清单与二进制 SHA-256 一致，重复目标拒绝。证据见[主窗口正常退出与 Windows 便携包](验证/2026-10-28-主窗口正常退出与Windows便携包.txt)；默认 WebView 缓存、跨平台和真实接管恢复联合仍不在已验证范围。

I355 Windows WebView 固定目录合同（2026-10-28，T1/T5，编码前登记）：由 Platform 在程序旁创建并检查 `config/webview`，Windows 主窗口禁用自动创建，改在 setup 中以 `WebviewWindowBuilder::data_directory` 传入该绝对路径；不能把绝对路径填进仅接受相对路径的 WindowConfig.data_directory。固定目录失败时，在创建 WebView/打开业务数据库之前使用原生 Win32 错误对话框提示并终止启动，不回退到系统目录；主库失败但目录有效时仍用原恢复界面。拒绝环境变量 WEBVIEW2_USER_DATA_FOLDER 覆盖，不修改进程环境。窗口构造失败显示固定错误，不输出原始 SDK 错误。正常和重复启动应复用固定缓存；文件/链接冲突、目录不可写及环境覆盖应失败且保留现场。外部不协作目录替换、WebView2 企业策略覆盖仍需真实环境核实。本增量仅开放 Windows；Linux 原生错误反馈与 macOS WKWebView 不支持 data_directory 的方案仍登记 D01，不宣称三平台便携要求已满足。

局部验证：本机 Windows 实际调试程序确认 WebView2 使用 `config/webview`（没有缓存目录环境覆盖），重启缓存保留；四类失败显示原生提示且确认后退出，不创建业务数据库；主库损坏时恢复界面及有效/无效候选检查仍可用。I355 当时仅检查调试程序，I356 后续已生成包含本修复的 release/便携包并实际复核。证据见 [Windows WebView 固定目录与启动失败提示](<验证/2026-10-28-Windows WebView固定目录与启动失败提示.txt>)、下段 I356。

I356 Windows release 便携产物复核合同（2026-10-28，T1/T5，验证前登记）：对包含 I355 的当前源码执行正式 release 构建，记录构建结果及二进制 SHA-256；以 I353 既有打包入口创建两个全新目录，发布目录保持空 config 且不启动，独立运行目录检查真实 release 的固定缓存、IPC、草稿关闭/重启及进程结束。不得设置 WEBVIEW2_USER_DATA_FOLDER 掩盖产品路径；仅测试子进程可设置回环调试参数。重复目标必须拒绝且原清单/二进制不变。旧产物保留并标记由新包替代，不修改旧哈希。构建、桌面启动或复制核对任一步失败均不把新包记为验收通过；不推断三平台、企业策略或跨设备云盘已完成。

局部验证：正式 Windows release 构建及实际打包通过，新产物 `dist-portable-windows-0.1.0-20261028-I356` 保持空 config；独立 release 的固定缓存、真实 IPC/SQLite、草稿关闭取消/确认、重启和正常退出通过，重复目标拒绝且原哈希不变。详见 [Windows 固定缓存 release 与便携产物](验证/2026-10-28-Windows固定缓存release与便携产物.txt)。

I357 Provider 本机桌面验收样例（2026-10-28，P1/P3/P5/P10/P14，验证前登记）：使用独立目录和当前真实调试程序，创建两个自定义、无需认证、仅含 `.invalid` 示例域名的 Provider；不请求上游、不写工具配置或系统密钥链。通过实际页面检查创建、详情、编辑及差异/离开守卫、搜索、排序和删除二次确认，配合真实 IPC/SQLite 核对持久状态，重启后重新读取。取消删除不得删除；确认仅删除本次测试 Provider。导入/导出若检查，应使用非敏感快照与真实后端，不注入 API 替身。不能把这些本地管理样例作为原生工具连接、凭据轮换、预设清单或三平台已验证的证据；失败应保留现场和实际结果。

局部验证：真实页面/IPC/SQLite 的创建/读取/编辑、非法地址拒绝不改库、差异/离开取消、中文名/域名/模型搜索、鼠标拖拽、冷启动完整持久化、导出/重复导入/原 ID 重放/缺失项恢复和删除确认通过。文件选择器/下载、真实凭据/上游/原生投影及其他平台仍未验证。详见 [Provider 真实桌面管理与排序持久化](验证/2026-10-28-Provider真实桌面管理与排序持久化.txt)。

I358 Linux 固定 WebView 目录与原生启动错误合同（2026-10-28，T1/T5，编码前登记）：复用 I355 的 AppPaths 目录检查和绝对路径主窗口构造，Linux 同样禁止自动创建窗口及默认系统缓存回退。Wry 0.57.0 的 webkitgtk/web_context.rs 明确把 base_cache_directory、base_data_directory 和 Cookie 路径绑定到传入目录；本合同只据此实现，不推断所有原生依赖的磁盘行为。原生错误提示复用 Tauri 依赖图中已锁定的 GTK 0.18.2，不通过 WebView、外部 shell 或桌面通知程序呈现，也不增加新版本的 GTK。

输入为程序位置和图形会话：Linux 程序目录必须是有效 UTF-8，非 UTF-8 输入在创建任何目录前返回 PathConflict，避免 Wry 的有损字符串转换把缓存写往另一路径。固定目录有效时，在主线程初始化 GTK，再打开数据库/恢复路由；有显示会话的目录错误用纯文本 GTK MessageDialog 提示，确认或关闭后结束启动，不创建 WebView；无可用图形会话时输出固定标准错误并结束启动，不打开数据库或尝试其他数据目录。目录正常但数据库失败仍可进入原数据库恢复界面。主窗口构造失败显示固定 WebKitGTK/目录提示，不暴露 SDK 原始错误。验收样例为正常/重复启动缓存复用、文件/符号链接/只读卷冲突保留、非 UTF-8 根、无显示会话、损坏库恢复入口及正常退出。Windows 分支行为保持；macOS 固定目录方案继续受 D01 约束。当前 Windows 主机没有已安装 WSL 发行版及 Linux Rust 目标，Linux 编译、GTK 交互、真实磁盘路径和平台产物必须另行验收，不能用 Windows 检查替代。

实现与检查记录：I358 已按上述合同编码，Windows `cargo check --offline --lib`、路径测试 3 项及相关 Rust 文件格式检查通过；Linux 依赖树离线解析确认复用 GTK 0.18.2。新增 Linux 非 UTF-8 根测试受平台 cfg 限制，本机未编译或执行；Linux GTK 与实际缓存仍为已实现但未验证，不升级 T1/T5 整项。详见[Linux 固定缓存与原生启动错误](验证/2026-10-28-Linux固定缓存与原生启动错误.txt)。未重建或替换 I356 Windows release。

I394 Windows正式release与便携恢复验收补充（2026-11-13，验证后归档）：本轮无生产实现变更，沿用I353/I356打包、固定缓存和坏库恢复合同。正式构建须使用仓库release配置，不以降低优化的调试程序冒充release；记录已列源码/配置摘要及二进制摘要，清洁发布目录保持空config不启动，独立同哈希目录执行实际桌面验证。新增业务校验使用正常UI/IPC，不植入主库/会话索引或替换API；真实文件下载与选择器导入和后端逐字段核对，项目引用测试不等于原生投影。数据库恢复应优先使用本次产品实际创建的恢复点，源程序正常退出后复制到独立目录并明确破坏该目录主库，经独立候选校验及确认发布后必须完整重启；退出后只读核对业务、原索引收据、源候选哈希、操作UUID子目录中的原坏库以及意图终态。索引收据变更数与最终事件基数分别记录。每次关闭须记录原进程退出码；缓存审计先于短窗口关闭执行，失败保留。无活动路由、无真实凭据样例及回环合成上游不得扩大外部资格或通过整项验收。

局部结果：正式release构建通过（Rust17分11秒，前端Vite19.14秒，29条既有告警），654份已列文件构建前后/最终摘要相同；24条累积桌面记录、9项打包测试、四次exit0和3轮实际缓存审计通过，首恢复轮缓存审计失败保留。正常与真实产品恢复点重启均保持60会话事件/6请求等业务，退出后只读完整性、源候选及隔离原库哈希通过。当前清洁发布目录为 dist-portable-windows-0.1.0-20261113-I394，未签名/需WebView2；I356作为历史产物保留。只补Windows限定证据，macOS/Linux、云盘跨设备、真实路由接管和凭据组合及77项整项状态保持。详见[Windows正式release与便携恢复](验证/2026-11-13-Windows正式release与便携恢复.txt)。

## 5. SQLite 数据库设计

### 5.1 数据存储约定

通用约定：时间点统一保存为 UTC Unix 毫秒整数，耗时使用毫秒，日汇总日期使用 UTC 的 `YYYY-MM-DD`。布尔字段只接受 `0`、`1`，协议、工具、模式和状态集合按第 22.3 节固定；外部能力未核实时使用 `unverified`，不通过新增数据库枚举绕过契约。文本主键显式声明 `NOT NULL`，数量及耗时不得为负。JSON 字段在数据库检查语法，在服务边界按具体类型校验，禁止写入密钥、OAuth Token 或认证 Header。

请求明细中未知 Token 用量为 `NULL`，确认未消耗才为 `0`；日汇总的 Token 字段保存已知数量之和，并通过未知用量尝试数表示不完整。不得将缺失字段的默认值当作真实零消耗。

### 5.2 数据库连接配置

每次打开数据库执行：

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 2000;
PRAGMA temp_store = MEMORY;
```

使用 `rusqlite` 管理 SQLite。配置及 pending 的提交必须优先保证持久性，所有写连接使用 `synchronous = FULL`，不以 WAL 的进程崩溃恢复能力替代断电持久性。迁移前备份必须使用 SQLite Online Backup API 或经验证的一致性快照，不能直接复制正在使用的 `config.db` 而忽略 WAL。备份先创建、校验并登记后才开始迁移；失败则保持旧数据库可用并停止迁移。恢复写入独立临时数据库，完成完整性检查后由用户选择并在应用关闭时安全替换，不在活动连接上覆盖数据库。文件和数据库的刷新仍依赖 OS、文件系统及存储设备的实现，平台断电保证需实测，不能宣称绝对零丢失。

常规配置操作使用受 Mutex 保护的连接；文件 I/O、密钥链访问和网络请求不持有 SQLite 写事务。路由请求日志使用容量 1024 的有界异步队列，批量上限 100 条或 250 ms；队列满时暂停生产者，持续 5 秒仍无法入队则标记采集缺口并返回可观察状态，禁止静默丢弃。正常退出排空队列不等于异常退出时零丢失。页面不得将存在已知采集缺口的统计显示为完整账单。

SQLite 查询、迁移、FTS 查询、Argon2id、CBOR 编解码和大文件哈希属于可能阻塞的工作，异步入口必须使用 `tokio::task::spawn_blocking` 或专用有界线程池，并设置取消边界和队列上限；不能在 Tokio 核心线程或 Tauri Command 线程直接执行无界扫描。取消只在事务、哈希块或 FTS 查询之间的安全边界生效，已提交事务不可回滚式取消。

### 5.3 核心数据表

#### 5.3.1 应用设置与备份索引

```sql
CREATE TABLE settings
(
    key        TEXT NOT NULL PRIMARY KEY,
    value_json TEXT    NOT NULL CHECK (json_valid(value_json)),
    revision   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at INTEGER NOT NULL
);

CREATE TABLE backup_records
(
    id           TEXT NOT NULL PRIMARY KEY,
    backup_type  TEXT    NOT NULL CHECK (backup_type IN
        ('database', 'tool_first_write', 'tool_takeover', 'operation_rollback', 'prompt')),
    operation_id TEXT,
    tool_id      TEXT,
    source_path_id TEXT,
    backup_path  TEXT    NOT NULL UNIQUE,
    content_hash TEXT    NOT NULL,
    file_size    INTEGER NOT NULL CHECK (file_size >= 0),
    storage_format TEXT NOT NULL CHECK (storage_format IN ('plain', 'encrypted')),
    envelope_version INTEGER CHECK (envelope_version IS NULL OR envelope_version >= 1),
    key_wrap_mode TEXT NOT NULL CHECK (key_wrap_mode IN ('none', 'keychain', 'recovery_password')),
    keychain_ref_json TEXT CHECK (keychain_ref_json IS NULL OR json_valid(keychain_ref_json)),
    verified_at  INTEGER,
    created_at   INTEGER NOT NULL,
    CHECK (
        (backup_type = 'operation_rollback' AND operation_id IS NOT NULL)
        OR backup_type <> 'operation_rollback'
    ),
    CHECK (
        (storage_format = 'plain' AND key_wrap_mode = 'none' AND envelope_version IS NULL AND keychain_ref_json IS NULL)
        OR (storage_format = 'encrypted' AND key_wrap_mode = 'keychain' AND envelope_version IS NOT NULL AND keychain_ref_json IS NOT NULL)
        OR (storage_format = 'encrypted' AND key_wrap_mode = 'recovery_password' AND envelope_version IS NOT NULL AND keychain_ref_json IS NULL)
    )
);
```

`settings` 保存主题、语言、备份策略、同步配置的非敏感部分，以及唯一的路由监听地址和端口。`routing.restore_modes` 按工具保存用户期望在重启后恢复的模式，与 `tool_bindings` 中已经发布到工具文件的模式分开；退出应用时恢复直连不会清除该意图，用户主动关闭路由时则更新为直连。I72的`cli.codex.windows.selection`只保存当前/前次受管候选准备操作UUID，revision使用该表既有列，默认无选用；不保存二进制、设备路径或完整发行清单，不进入配置云快照。每个键在应用层有明确类型和默认值；Provider、绑定、用量和待完成操作的完整数据不复制到该表。同步认证信息也只保存密钥链引用，不提供数据目录覆盖设置。

`backup_records` 只保存文件索引，不保存备份正文。`source_path_id` 只能是由工具契约生成的稳定路径标识，不能保存绝对路径；需要恢复时由当前契约重新解析实际路径。`content_hash`／`file_size` 对应实际存储的备份字节；加密备份使用密文校验值和大小，明文哈希只在认证解密后的载荷中校验。`verified_at` 只有在完整性、解密（适用时）及恢复内容校验通过后才填写。`key_wrap_mode = keychain` 时 `keychain_ref_json` 只保存备份数据密钥的引用；`key_wrap_mode = recovery_password` 时封装信息只在加密信封内，数据库不保存本机密钥链引用。SQL 约束禁止明文记录携带加密元数据，也禁止加密记录缺少对应的密钥封装信息。未知敏感性按含凭据处理；纯明文备份仅限能确定不含秘密的内容。

首次写入备份与每次路由接管前的恢复点分开记录；每个发布操作还为将被替换的现有文件创建操作级回滚点，直到文件和数据库提交完成后才允许清理；同一次操作可复用已校验且源哈希相同的恢复点，避免重复复制。原文件不存在时在待完成操作中记录该状态，不生成备份文件。创建备份前先在 pending 文件记录中登记预期路径；备份文件原子写入后登记索引。崩溃恢复按 pending 中的路径核对已写入但尚未登记索引的备份，不能把它当成成功备份。启动时检查索引与文件是否一致。

含凭据的原始配置只能以加密形式保存恢复点，不能直接复制原文。加密信封、算法、参数和恢复失败基线按第 22.9 节固定；D07 只记录平台密钥链能力和安全核实证据。密钥不可用时不回退到明文；在加密实现和恢复测试完成前，不得对含凭据文件执行需要恢复点的覆盖操作。

#### 5.3.2 Provider 基础信息

```sql
CREATE TABLE providers
(
    id             TEXT NOT NULL PRIMARY KEY,
    name           TEXT    NOT NULL,
    name_zh        TEXT,
    category       TEXT    NOT NULL CHECK (category IN ('official', 'custom', 'local', 'preset')),
    protocol       TEXT    NOT NULL CHECK (protocol IN ('anthropic_messages', 'openai_chat', 'openai_responses', 'gemini_native')),
    base_url       TEXT    NOT NULL,
    auth_type      TEXT    NOT NULL CHECK (auth_type IN ('api_key', 'oauth', 'custom_header', 'none')),
    route_eligibility TEXT NOT NULL DEFAULT 'unknown' CHECK (route_eligibility IN ('allowed', 'denied', 'unknown')),
    verification_state TEXT NOT NULL DEFAULT 'unverified' CHECK (verification_state IN ('verified', 'unverified', 'expired', 'invalid')),
    verified_at    INTEGER,
    verification_source TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order     INTEGER NOT NULL DEFAULT 0,
    metadata_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);
```

`category` 使用固定枚举字符串：`official`、`custom`、`local`、`preset`；`auth_type`、`route_eligibility` 和 `verification_state` 分别表达认证方式、路由资格和核验状态，三者不能互相推断。`protocol` 使用固定枚举字符串：`anthropic_messages`、`openai_chat`、`openai_responses`、`gemini_native`。凭据引用统一由 `provider_credentials` 读取，不在 Provider 主表重复保存；`credential_kind` 只能使用下划线命名的固定值，禁止再引入 `api-key` 或 `oauth-access-token` 变体。

I359 为现有 `metadata_json` 保留本机键 `presetSource`，字段为 `formatVersion=1`、`presetId`、`seedVersion`、`baseline` 和 `userFieldSet`。baseline 只含既有非敏感 ProviderPatch，用户字段限定为 name/nameZh/category/protocol/baseUrl/authType/models；启用、排序、凭据及价格不纳入模板。ADSN 与普通 Provider 导出省略该本机来源，未知 metadata 继续拒绝；ADSN 替换已有连接时保留本机来源并在模型临时改名前记录改变字段。复用 schema 10 的现有列，不新增表或迁移。

#### 5.3.3 Provider 模型与能力

```sql
CREATE TABLE provider_models
(
    id                                     TEXT NOT NULL PRIMARY KEY,
    provider_id                            TEXT    NOT NULL,
    model_id                               TEXT    NOT NULL,
    display_name                           TEXT,
    context_window                         INTEGER CHECK (context_window >= 0),
    supports_tools                         INTEGER NOT NULL DEFAULT 0 CHECK (supports_tools IN (0, 1)),
    supports_thinking                      INTEGER NOT NULL DEFAULT 0 CHECK (supports_thinking IN (0, 1)),
    supports_vision                        INTEGER NOT NULL DEFAULT 0 CHECK (supports_vision IN (0, 1)),
    input_price_per_million_nano_usd        INTEGER CHECK (input_price_per_million_nano_usd >= 0),
    output_price_per_million_nano_usd       INTEGER CHECK (output_price_per_million_nano_usd >= 0),
    cache_read_price_per_million_nano_usd   INTEGER CHECK (cache_read_price_per_million_nano_usd >= 0),
    cache_write_price_per_million_nano_usd  INTEGER CHECK (cache_write_price_per_million_nano_usd >= 0),
    metadata_json                          TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    revision                               INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    UNIQUE (provider_id, model_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);
```

模型能力只作为路由和界面提示，不能替代上游实际能力验证。四个价格字段是该 Provider 的覆盖价；`NULL` 表示使用默认价格，`0` 表示明确免费。

#### 5.3.4 模型默认价格

```sql
CREATE TABLE model_pricing
(
    model_id                              TEXT NOT NULL PRIMARY KEY,
    display_name                          TEXT    NOT NULL,
    input_price_per_million_nano_usd       INTEGER CHECK (input_price_per_million_nano_usd >= 0),
    output_price_per_million_nano_usd      INTEGER CHECK (output_price_per_million_nano_usd >= 0),
    cache_read_price_per_million_nano_usd  INTEGER CHECK (cache_read_price_per_million_nano_usd >= 0),
    cache_write_price_per_million_nano_usd INTEGER CHECK (cache_write_price_per_million_nano_usd >= 0),
    price_source                          TEXT    NOT NULL CHECK (price_source IN ('builtin', 'imported', 'user')),
    revision                              INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at                            INTEGER NOT NULL
);
```

价格单位统一为“每百万 Token 的纳美元”。逐项优先使用 `provider_models` 覆盖价，再使用 `model_pricing` 默认价；缺少本次实际消耗类别的价格时标记未计价，不能把未知价格当作免费。内置价格更新和外部导入不得覆盖用户自定义价格。

models.dev 固定四类价格的导入与来源记录见 §5.3.4 和 §20.2。该表不能表达已观察到的分档、超长上下文、推理及音频计价；复杂规则的领域模型和迁移登记为 §20.2 的 I08，决议前不将这些条目压平成四个单价。

#### 5.3.5 Provider 凭据引用

```sql
CREATE TABLE provider_credentials
(
    provider_id      TEXT    NOT NULL,
    credential_kind  TEXT    NOT NULL CHECK (credential_kind IN ('api_key', 'oauth_access_token', 'oauth_refresh_token', 'custom_header')),
    slot             TEXT    NOT NULL DEFAULT '',
    credential_ref_version INTEGER NOT NULL DEFAULT 1 CHECK (credential_ref_version >= 1),
    keychain_service TEXT    NOT NULL,
    keychain_account TEXT    NOT NULL,
    account_label    TEXT,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    PRIMARY KEY (provider_id, credential_kind, slot),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);
```

该表只保存密钥链引用，不保存 Key、Access Token 或 Refresh Token。使用 `(provider_id, credential_kind, slot)` 联合主键，使同一 Provider 可以同时持有 OAuth Access Token、Refresh Token 和多个命名的自定义 Header；`api_key`、OAuth 凭据的 `slot` 固定为空字符串，`custom_header` 必须使用契约声明的稳定槽位。

#### 5.3.6 工具模式与当前选择

```sql
CREATE TABLE tool_bindings
(
    tool_id             TEXT NOT NULL PRIMARY KEY,
    mode                TEXT    NOT NULL CHECK (mode IN ('direct', 'routing', 'aggregation')),
    current_provider_id TEXT,
    direct_provider_id  TEXT,
    route_provider_id   TEXT,
    revision            INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at          INTEGER NOT NULL,
    FOREIGN KEY (current_provider_id) REFERENCES providers (id),
    FOREIGN KEY (direct_provider_id) REFERENCES providers (id),
    FOREIGN KEY (route_provider_id) REFERENCES providers (id)
);
```

`mode` 是最后一次成功发布并提交数据库的模式，不代表外部工具已经加载；`current_provider_id` 表示单 Provider 工具的当前选择，`direct_provider_id` 保存退出路由时恢复的直连选择。涉及工具配置的模式和选择只在配置发布成功后的同一事务中更新，`revision` 同时单调递增。`route_provider_id` 记录 Routing 的上游选择，可以在故障转移时单独更新；并发请求实际使用的 Provider 以请求明细为准。共存式工具可以将 `current_provider_id` 置空，由 `tool_provider_bindings` 记录多个 Provider。

#### 5.3.7 工具与 Provider 绑定

```sql
CREATE TABLE tool_provider_bindings
(
    tool_id            TEXT    NOT NULL,
    provider_id        TEXT    NOT NULL,
    enabled            INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order         INTEGER NOT NULL DEFAULT 0,
    config_patch_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(config_patch_json)),
    model_mapping_json TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(model_mapping_json)),
    revision           INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at         INTEGER NOT NULL,
    PRIMARY KEY (tool_id, provider_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);
```

该表供单 Provider 与共存式工具共用。`config_patch_json` 只保存适配器允许的工具专属非敏感连接字段，`model_mapping_json` 保存工具模型槽位到真实模型的映射；不得覆盖 Provider 的凭据或混入 Hooks、权限、MCP 等无关配置。工具原文件中的未知字段继续通过读取、合并和原子写入保留。生效时同时检查 Provider 和绑定的启用状态。

#### 5.3.8 工具配置快照

```sql
CREATE TABLE tool_snapshots
(
    tool_id          TEXT NOT NULL,
    file_path        TEXT NOT NULL,
    file_hash        TEXT,
    desired_hash     TEXT,
    projection_version TEXT,
    file_modified_at INTEGER,
    last_imported_at INTEGER,
    last_written_at  INTEGER,
    last_verified_at INTEGER,
    restart_required INTEGER CHECK (restart_required IN (0, 1)),
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    restore_backup_id TEXT,
    sync_status      TEXT NOT NULL CHECK (sync_status IN
        ('pending', 'synced', 'external_drift', 'conflict', 'recovery_required', 'unsupported', 'error')),
    PRIMARY KEY (tool_id, file_path),
    FOREIGN KEY (restore_backup_id) REFERENCES backup_records (id)
);
```

`file_hash` 是最近一次读取时观察到的实际文件哈希，`desired_hash` 是数据库已提交配置对应的投影哈希；两者分开保存，不能把目标哈希当成文件已写入的证明。`projection_version` 指适配器及字段契约版本。`last_verified_at` 记录读回并验证目标内容的时间；`restart_required = NULL` 表示该工具是否需要重启尚未核实。`restore_backup_id` 指向本次路由接管前的备份，而非首次写入备份。恢复时核对当前受管文件哈希；外部修改按第 9 节处理，不能直接用旧备份覆盖用户新内容。

#### 5.3.9 路由策略配置

```sql
CREATE TABLE routing_configs
(
    tool_id                    TEXT NOT NULL PRIMARY KEY,
    max_attempts               INTEGER NOT NULL DEFAULT 3 CHECK (max_attempts BETWEEN 1 AND 3),
    first_byte_timeout_seconds INTEGER NOT NULL DEFAULT 60 CHECK (first_byte_timeout_seconds BETWEEN 1 AND 3600),
    idle_timeout_seconds       INTEGER NOT NULL DEFAULT 120 CHECK (idle_timeout_seconds BETWEEN 1 AND 3600),
    request_timeout_seconds    INTEGER NOT NULL DEFAULT 600 CHECK (request_timeout_seconds BETWEEN 1 AND 86400),
    failover_enabled           INTEGER NOT NULL DEFAULT 0 CHECK (failover_enabled IN (0, 1)),
    circuit_failure_threshold  INTEGER NOT NULL DEFAULT 3 CHECK (circuit_failure_threshold >= 1),
    circuit_success_threshold  INTEGER NOT NULL DEFAULT 2 CHECK (circuit_success_threshold >= 1),
    circuit_cooldown_seconds   INTEGER NOT NULL DEFAULT 60 CHECK (circuit_cooldown_seconds >= 1),
    half_open_max_probes        INTEGER NOT NULL DEFAULT 1 CHECK (half_open_max_probes >= 1),
    pricing_model_source       TEXT    NOT NULL DEFAULT 'response' CHECK (pricing_model_source IN ('request', 'response')),
    revision                   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at                 INTEGER NOT NULL
);
```

所有工具共用一个进程内路由服务。监听地址固定为 `127.0.0.1`，端口统一保存在 `settings` 的 `routing.listen_port`，默认值为 `15721`，允许用户在 `1024`～`65535` 范围内配置。端口变更必须先验证新端口可监听，再通过配置发布管线更新所有已接管工具的路由地址；端口被占用时不得自动选择其他端口。运行意图由工具模式和待完成操作恢复，实际监听状态通过内存和事件报告，历史运行记录不作为当前监听状态的依据。

`max_attempts` 包含首次请求，默认最多尝试三次；`failover_enabled` 只作用于 Routing。`pricing_model_source` 明确按请求模型还是响应模型计价，请求模型中的聚合别名先解析为真实模型。选定的计价模型及价格快照写入请求明细，历史费用以已记录的计价依据为准。

服务层还必须校验 `request_timeout_seconds >= idle_timeout_seconds >= first_byte_timeout_seconds`，并拒绝未知工具的路由配置。数据库 CHECK 负责基础范围，跨字段和工具能力约束由 Repository 事务内校验，不能只依赖前端表单。

```sql
CREATE TABLE route_credentials
(
    tool_id          TEXT NOT NULL PRIMARY KEY,
    auth_mode        TEXT NOT NULL CHECK (auth_mode IN ('header_token', 'api_key_token', 'loopback_untrusted')),
    keychain_service TEXT,
    keychain_account TEXT,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    CHECK (
        (auth_mode = 'loopback_untrusted' AND keychain_service IS NULL AND keychain_account IS NULL)
        OR (auth_mode IN ('header_token', 'api_key_token') AND keychain_service IS NOT NULL AND keychain_account IS NOT NULL)
    )
);
```

`route_credentials` 只保存每个工具的路由 token 引用，不保存 token 正文；token 由 Platform 使用操作系统随机数生成、保存到系统密钥链并与工具隔离。`loopback_untrusted` 必须由用户显式确认，不能作为缺少 token 时的自动回退。`auth_mode` 必须与工具契约和实际投影槽位一致，路由资格、Provider 凭据和路由 token 是三套独立状态。

#### 5.3.10 路由成员

```sql
CREATE TABLE routing_members
(
    tool_id     TEXT    NOT NULL,
    provider_id TEXT    NOT NULL,
    member_type TEXT    NOT NULL CHECK (member_type IN ('failover', 'aggregation')),
    sort_order  INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    is_default  INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (tool_id, provider_id, member_type),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);
```

`member_type` 取值为 `failover` 或 `aggregation`。Aggregation 不读取 `failover` 队列。

#### 5.3.11 聚合模型别名

```sql
CREATE TABLE routing_model_aliases
(
    tool_id     TEXT NOT NULL,
    alias       TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model_id    TEXT NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (tool_id, alias),
    FOREIGN KEY (provider_id, model_id)
        REFERENCES provider_models (provider_id, model_id) ON DELETE CASCADE
);
```

聚合别名显式保存，添加模型或重启后不会重新分配既有别名。服务层在同一事务中校验并更新聚合成员、唯一默认 Provider 和别名关系。

#### 5.3.12 Provider 健康状态

```sql
CREATE TABLE provider_health
(
    tool_id               TEXT    NOT NULL,
    provider_id           TEXT    NOT NULL,
    state                 TEXT    NOT NULL DEFAULT 'closed' CHECK (state IN ('closed', 'open', 'half_open')),
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    consecutive_successes INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_successes >= 0),
    total_requests        INTEGER NOT NULL DEFAULT 0 CHECK (total_requests >= 0),
    failed_requests       INTEGER NOT NULL DEFAULT 0 CHECK (failed_requests >= 0),
    opened_at             INTEGER,
    last_error            TEXT,
    updated_at            INTEGER NOT NULL,
    circuit_epoch         INTEGER NOT NULL DEFAULT 0 CHECK (circuit_epoch >= 0),
    probe_token           TEXT CHECK (probe_token IS NULL OR state = 'half_open'),
    PRIMARY KEY (tool_id, provider_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);
```

`circuit_epoch`、`probe_token` 由 `0002_add_circuit_probe_generation.sql` 迁移加入；既有迁移文件保持不变。启动、重置和租约规则见 §11.6。

#### 5.3.13 待完成操作与文件发布记录

`0001_initial.sql` 必须先创建通用 `operations`，再创建本节的 `pending_operations` 和后续凭据 pending 表；文档代码块仅按职责分组展示，外键不能省略。

```sql
CREATE TABLE pending_operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    tool_id            TEXT,
    operation_type     TEXT    NOT NULL,
    request_hash       TEXT    NOT NULL,
    target_provider_id TEXT,
    target_state_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(target_state_json)),
    expected_revision  INTEGER NOT NULL CHECK (expected_revision >= 0),
    source_versions_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(source_versions_json)),
    recovery_action    TEXT NOT NULL DEFAULT 'forward' CHECK (recovery_action IN ('forward', 'rollback')),
    phase              TEXT    NOT NULL CHECK (phase IN
        ('preparing', 'prepared', 'publishing', 'files_published', 'rolling_back', 'recovery_required')),
    format_version     INTEGER NOT NULL DEFAULT 1 CHECK (format_version >= 1),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    CHECK ((operation_type = 'project_native_apply' AND tool_id IS NULL) OR
           (operation_type <> 'project_native_apply' AND tool_id IS NOT NULL)),
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);

CREATE TABLE pending_operation_files
(
    operation_id TEXT    NOT NULL,
    file_path    TEXT    NOT NULL,
    tool_id      TEXT    NOT NULL CHECK (length(tool_id) > 0),
    before_hash  TEXT,
    after_hash   TEXT NOT NULL,
    temp_path    TEXT,
    rollback_temp_path TEXT,
    backup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(backup_plan_json)),
    rollback_backup_id TEXT,
    phase        TEXT NOT NULL CHECK (phase IN ('planned', 'staged', 'published', 'recovery_required')),
    PRIMARY KEY (operation_id, file_path),
    FOREIGN KEY (operation_id) REFERENCES pending_operations (operation_id)
        ON DELETE CASCADE,
    FOREIGN KEY (rollback_backup_id) REFERENCES backup_records (id)
);
```

`target_state_json` 保存本次操作发布成功后需要提交的工具模式、绑定和别名等非敏感状态，使恢复流程能够重放数据库提交；不只依靠目标 Provider 推断整个操作。
I299（v10）将项目原生pending的父tool_id明确设为NULL，operations.owner_kind/project与owner_id标识项目；每文件tool_id保存实际工具，不能以某个工具替代整个项目。新计划format_version=2且cursor保留publicationFormatVersion=2与按路径排序的fileOwnerList；缺失逐文件收据时拒绝恢复，v9迁移的format_version=1单工具记录才允许核对旧父工具后恢复。项目原生成功仍须后续联合事务，通用配置完成接口不能直接返回committed。
`before_hash = NULL` 唯一表示发布前文件不存在；目标内容生成后 `after_hash` 必须非空。phase 只作恢复进度提示，不作为文件已发布或数据库已提交的事实依据；恢复必须重新读取文件并比对哈希。操作的所有目标文件、目标数据库状态、临时路径和回滚点引用须在发布第一个文件前登记完整，不能边发布边补全操作清单。

`backup_plan_json` 保存将要创建的恢复点 ID、类型、路径及加密密钥引用，不含正文；准备阶段先登记，再创建文件和填写 `rollback_backup_id`。`expected_revision` 是计划生成时该工具的配置版本，初次没有绑定行时按版本 0 处理；数据库提交使用比较后更新或首次插入，版本不同则保留 pending、将 `phase` 置为 `recovery_required` 并返回 `conflict`，不把旧操作提交到较新的绑定上。`source_versions_json` 保存参与投影的资源 ID、非敏感内容版本指纹、契约版本和凭据引用代次；发布前及恢复提交前重新核实，防止 Provider 编辑、资源删除或凭据轮换后重放旧计划。指纹不使用凭据正文。

所有改变工具投影状态的路径都须使用相同的工具与目标锁，含 Provider、MCP、Prompt、项目切换和路由模式变更；纯路由请求的上游选择不重放为旧操作目标。`recovery_action` 记录前滚或用户选择的回滚，回滚意图须在执行任何恢复写入前持久化；`rollback_temp_path` 登记回滚时使用的临时路径。新操作遇到尚未解决的关联 pending 时返回需要恢复，不抢占或重置旧记录。

配置发布之外的长任务也必须登记在同一张通用操作表中，不能只靠事件或内存任务 ID：

```sql
CREATE TABLE operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    operation_kind     TEXT NOT NULL CHECK (operation_kind IN
        ('config_publish', 'credential', 'mcp_sync', 'prompt_sync', 'skill_install',
         'skill_sync', 'session_delete', 'session_index', 'backup', 'sync', 'cli', 'quota')),
    owner_kind         TEXT NOT NULL CHECK (owner_kind IN ('app', 'tool', 'provider', 'mcp', 'prompt', 'skill', 'session', 'project', 'sync')),
    owner_id           TEXT,
    phase              TEXT NOT NULL CHECK (phase IN
        ('queued', 'preparing', 'running', 'transferring', 'indexing', 'publishing',
         'committing', 'cleaning', 'waiting_user', 'cancelling', 'files_published', 'rolling_back', 'completed', 'failed', 'recovery_required')),
    status             TEXT NOT NULL CHECK (status IN ('accepted', 'running', 'committed', 'completed', 'not_published', 'rolled_back', 'cancel_requested', 'cancelled', 'recovery_required', 'failed')),
    progress_current   INTEGER NOT NULL DEFAULT 0 CHECK (progress_current >= 0),
    progress_total     INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    cancellable        INTEGER NOT NULL DEFAULT 0 CHECK (cancellable IN (0, 1)),
    cancel_requested   INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
    recovery_state     TEXT NOT NULL DEFAULT 'none' CHECK (recovery_state IN ('none', 'pending', 'required', 'completed')),
    error_code         TEXT,
    error_message      TEXT,
    cleanup_status     TEXT NOT NULL DEFAULT 'none' CHECK (cleanup_status IN ('none', 'pending', 'completed', 'failed')),
    remote_etag        TEXT,
    remote_manifest_hash TEXT,
    cursor_json        TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(cursor_json)),
    revision           INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    completed_at       INTEGER
);
```

`operations` 是 `operation_status`、`task_cancel`、事件推送和崩溃恢复的唯一权威状态。配置发布的 `pending_operations` 保存逐文件恢复细节，并以相同 `operation_id` 对应一行 `operations`；Skill、MCP/Prompt 同步、会话删除／索引、WebDAV/S3、CLI 安装／升级、备份和额度刷新都必须使用该表。`phase` 由领域定义但必须有稳定枚举；`progress_total = NULL` 表示总量未知。取消只设置 `cancel_requested`，服务在可取消边界检查后进入 `cancelled`；文件替换、数据库提交、密钥链交换和已发送的非幂等网络请求不可强制中断。`remote_etag`、`remote_manifest_hash`、`cursor_json` 用于同步断点和恢复，不能由 UI 私自修改。

```sql
CREATE TABLE config_operation_results
(
    operation_id TEXT NOT NULL PRIMARY KEY,
    tool_id      TEXT,
    request_hash TEXT NOT NULL,
    result       TEXT NOT NULL CHECK (result IN ('committed', 'not_published', 'rolled_back')),
    revision     INTEGER CHECK (revision >= 0),
    cleanup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(cleanup_plan_json)),
    cleanup_status TEXT NOT NULL DEFAULT 'pending' CHECK (cleanup_status IN ('pending', 'completed')),
    completed_at INTEGER NOT NULL
);
```

该表用于配置写入幂等结果查询和提交后的遗留物清理。`request_hash` 与 pending 中相同，对不敏感的命令类型、目标资源 ID 和期望版本计算，禁止使用密钥正文计算。完成事务同时保存结果、仍需清理的路径与归属依据并删除 pending；安全清理完成后才将 `cleanup_status` 置为 `completed`，清理失败不撤销已提交配置。结果查询先检查此表再检查 pending。同一 ID 携带不同请求参数返回 `OperationIdConflict`；结果保留至用户显式删除相关历史，不依赖 UI 临时内存去重。未完成清理的记录和被 pending 引用的恢复点不得删除。

#### 5.3.14 请求明细、用量去重与日汇总

```sql
CREATE TABLE request_logs
(
    attempt_id         TEXT NOT NULL PRIMARY KEY,
    request_id         TEXT    NOT NULL,
    tool_id            TEXT    NOT NULL,
    data_source        TEXT    NOT NULL CHECK (data_source IN
        ('routing', 'claude_session', 'codex_session', 'gemini_session')),
    session_id         TEXT,
    provider_id        TEXT,
    requested_model    TEXT,
    actual_model       TEXT,
    pricing_model      TEXT,
    is_final_attempt   INTEGER NOT NULL DEFAULT 0 CHECK (is_final_attempt IN (0, 1)),
    is_success         INTEGER CHECK (is_success IN (0, 1)),
    request_outcome    TEXT CHECK (request_outcome IN ('success', 'failure', 'unknown', 'cancelled')),
    request_error_code TEXT,
    attempt_number     INTEGER NOT NULL DEFAULT 1 CHECK (attempt_number > 0),
    dispatch_state     TEXT NOT NULL DEFAULT 'unknown' CHECK (dispatch_state IN
        ('not_dispatched', 'dispatched', 'responded', 'unknown')),
    status_code        INTEGER,
    input_tokens       INTEGER CHECK (input_tokens >= 0),
    output_tokens      INTEGER CHECK (output_tokens >= 0),
    cache_read_tokens  INTEGER CHECK (cache_read_tokens >= 0),
    cache_write_tokens INTEGER CHECK (cache_write_tokens >= 0),
    latency_ms         INTEGER CHECK (latency_ms >= 0),
    first_byte_ms      INTEGER CHECK (first_byte_ms >= 0),
    request_latency_ms INTEGER CHECK (request_latency_ms >= 0),
    request_first_byte_ms INTEGER CHECK (request_first_byte_ms >= 0),
    cost_nano_usd      INTEGER CHECK (cost_nano_usd >= 0),
    pricing_status     TEXT    NOT NULL DEFAULT 'unpriced' CHECK (pricing_status IN ('priced', 'unpriced', 'not_billable')),
    pricing_snapshot_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(pricing_snapshot_json)),
    error_code         TEXT,
    error_summary      TEXT,
    created_at         INTEGER NOT NULL,
    CHECK ((pricing_status = 'unpriced' AND cost_nano_usd IS NULL)
        OR (pricing_status = 'priced' AND cost_nano_usd IS NOT NULL AND cost_nano_usd >= 0)
        OR (pricing_status = 'not_billable' AND cost_nano_usd IS NOT NULL AND cost_nano_usd = 0))
);

CREATE TABLE usage_dedup
(
    tool_id         TEXT    NOT NULL,
    data_source     TEXT    NOT NULL,
    source_event_id TEXT    NOT NULL,
    semantic_id     TEXT,
    request_id      TEXT    NOT NULL,
    attempt_id      TEXT    NOT NULL,
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (tool_id, data_source, source_event_id)
);

CREATE TABLE usage_daily_rollups
(
    id                     INTEGER PRIMARY KEY,
    usage_date             TEXT    NOT NULL,
    tool_id                TEXT    NOT NULL,
    data_source            TEXT    NOT NULL,
    provider_id            TEXT,
    requested_model        TEXT,
    actual_model           TEXT,
    pricing_model          TEXT,
    request_count          INTEGER NOT NULL DEFAULT 0 CHECK (request_count >= 0),
    success_count          INTEGER NOT NULL DEFAULT 0 CHECK (success_count >= 0),
    outcome_sample_count   INTEGER NOT NULL DEFAULT 0 CHECK (outcome_sample_count >= 0),
    attempt_count          INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    input_tokens           INTEGER NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens          INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    cache_read_tokens      INTEGER NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0),
    cache_write_tokens     INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    cost_nano_usd          INTEGER NOT NULL DEFAULT 0 CHECK (cost_nano_usd >= 0),
    unpriced_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (unpriced_attempt_count >= 0),
    unknown_usage_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (unknown_usage_attempt_count >= 0),
    latency_sum_ms         INTEGER NOT NULL DEFAULT 0 CHECK (latency_sum_ms >= 0),
    latency_sample_count   INTEGER NOT NULL DEFAULT 0 CHECK (latency_sample_count >= 0),
    first_byte_sum_ms      INTEGER NOT NULL DEFAULT 0 CHECK (first_byte_sum_ms >= 0),
    first_byte_sample_count INTEGER NOT NULL DEFAULT 0 CHECK (first_byte_sample_count >= 0),
    output_rate_token_sum  INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_token_sum >= 0),
    output_rate_duration_sum_ms INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_duration_sum_ms >= 0),
    output_rate_sample_count INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_sample_count >= 0),
    updated_at             INTEGER NOT NULL
);
```

`request_logs` 是路由和会话扫描共用的用量明细，不再各存一份计费记录。一次逻辑请求保持同一 `request_id`，每次上游尝试拥有不同的 `attempt_id`；会话记录也由扫描器生成稳定的内部 ID。路由进行中各尝试保持 `is_final_attempt = 0`，请求结束时只将最终尝试标记为 `1`，用于请求次数；最终成功次数优先使用 `request_outcome`，旧记录该字段为 NULL 时才回退到 `is_success`。后者始终保留单次尝试事实，不能用逻辑取消或中断覆盖。会话扫描确认请求完成后也显式标记终态。尝试次数、Token 和已知费用按所有尝试汇总，失败重试不会覆盖先前消耗。无法确认成功状态的会话记录保留 `is_success = NULL`。进程异常退出遗留的已持久化路由请求在启动恢复时按尝试序号确定最终尝试，标记逻辑中断/unknown，不重放上游。尚未持久化的尝试属于 D17 采集缺口。

上述四个列由 `0003_add_request_outcome_and_attempt_phase.sql` 迁移引入；既有记录和初始迁移文件保持不变。路由尝试序号限定 1～3，会话来源只要求正整数；发送阶段不能依据客户端是否收到响应来猜测。迁移前一致性备份、事务提交与启动恢复规则见 §5.3.14 和 §13.3。

`latency_ms`、`first_byte_ms` 表示单次上游尝试耗时；最终尝试的 `request_latency_ms`、`request_first_byte_ms` 保存包含重试等待的完整逻辑请求耗时。日汇总的耗时合计和样本数只使用最终尝试的完整请求耗时，不能将最后一次尝试的耗时当成用户实际等待时间。

`pricing_snapshot_json` 保存实际使用的四类单价、价格来源、单位和舍入规则。未计价费用为 `NULL`，不是 `0`；日汇总保存已知费用合计并通过 `unpriced_attempt_count` 标记费用不完整。四类 Token 在明细中分别允许 `NULL`，表示该类别用量未知，不能用默认零补齐；日汇总只累加各类别已知值，并以 `unknown_usage_attempt_count` 记录至少一个类别未知的尝试数。只有能确认无对应消耗时才写零；会话列表的 Token 缓存也保留未知语义。界面同时显示不完整标记，不能把已知数量或费用当成完整账单。

`usage_dedup` 保存来源事件到规范请求、尝试 ID 的映射。`source_event_id` 优先使用工具原生事件 ID，否则组合原生会话 ID、稳定的事件位置和内容哈希，不能仅用文件路径、扫描偏移或正文哈希；`semantic_id` 只使用能证明同一上游响应的稳定标识，支持跨来源或会话分支匹配。该表不外键关联明细，明细归档后仍保留去重依据。无法可靠匹配的跨来源记录按来源分别展示统计，不靠时间接近或 Token 相同直接合并，也不直接相加为统一总额。

同一来源重复扫描直接更新已有尝试，累计 Token 快照先转换成增量事件。跨来源可靠匹配时以路由记录为准补全同一尝试，并将两个来源事件映射到同一组内部 ID；会话先到、路由后到也按该规则在事务内合并。已归档事件再次出现时通过去重映射跳过，不能因明细不存在而重新插入；需要修正历史用量时显式按日重算受影响汇总，不能再次追加旧事件。

默认保留最近 30 天的请求明细。最终尝试也早于保留期且请求已结束时，才将整个请求的全部尝试在同一事务内按 UTC 日期、工具、来源、Provider、请求模型、实际模型和计价模型汇总，再删除对应明细；未结束请求整体保留，避免丢失后续终态。日汇总与在线明细以尝试 ID 为界互斥，统计时合并两者，不直接丢弃保留期外仍未归档的明细；重复执行归档不会重复累加。平均耗时由总耗时除以样本数计算，最终成功率只使用成功状态已知的 `outcome_sample_count` 作为分母。`usage_dedup` 保留到对应统计范围被用户明确删除，保证文件重写、分支或重扫不会重新累计已归档事件。

30 天外保留汇总维度、已知用量与未知用量标记、已知费用和未计价数量，不承诺逐请求审计或自动重新计价；需要历史重算时必须有完整原始来源或备份，不能使用当前单价覆盖历史汇总。

请求明细不保存 API Key、Authorization Header 和默认请求正文。错误只保存脱敏摘要；Provider 和会话标识不设置级联删除外键，删除配置或会话不会自动删除历史用量记录。明细索引和日汇总唯一性见第 5.6 节。

#### 5.3.15 跨密钥链操作日志

```sql
CREATE TABLE credential_pending_operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    owner_kind         TEXT NOT NULL CHECK (owner_kind IN ('provider', 'mcp', 'sync', 'tool')),
    owner_id           TEXT NOT NULL,
    operation_type     TEXT NOT NULL CHECK (operation_type IN ('create', 'update', 'delete')),
    previous_refs_json TEXT NOT NULL CHECK (json_valid(previous_refs_json)),
    target_refs_json   TEXT NOT NULL CHECK (json_valid(target_refs_json)),
    phase              TEXT NOT NULL CHECK (phase IN
        ('prepared', 'secrets_staged', 'database_committed', 'cleanup_required', 'recovery_required')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);
```

该表只保存凭据引用和不敏感操作元数据，不保存任何密钥链正文。`target_refs_json` 按凭据种类保存本次新引用，可将 OAuth Access Token 与 Refresh Token 作为一个组更新。每个凭据所有者同一时刻最多有一个未完成更新；应用层按所有者串行化并在启动时协调此表与密钥链。

### 5.4 资源、项目与会话数据表

#### 5.4.1 MCP 服务与工具绑定

```sql
CREATE TABLE mcp_servers
(
    id          TEXT NOT NULL PRIMARY KEY,
    name        TEXT    NOT NULL,
    config_json TEXT    NOT NULL CHECK (json_valid(config_json)),
    description TEXT,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE mcp_credentials
(
    mcp_id           TEXT NOT NULL,
    slot             TEXT NOT NULL,
    credential_kind  TEXT NOT NULL CHECK (credential_kind IN ('api_key', 'oauth_access_token', 'oauth_refresh_token', 'custom_header')),
    keychain_service TEXT NOT NULL,
    keychain_account TEXT NOT NULL,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    PRIMARY KEY (mcp_id, slot),
    FOREIGN KEY (mcp_id) REFERENCES mcp_servers (id) ON DELETE CASCADE
);

CREATE TABLE mcp_bindings
(
    mcp_id  TEXT    NOT NULL,
    tool_id TEXT    NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (mcp_id, tool_id),
    FOREIGN KEY (mcp_id) REFERENCES mcp_servers (id) ON DELETE CASCADE
);
```

`mcp_servers.config_json` 只能保存经过边界校验的非敏感配置和类型化凭据引用，例如 `{ "credential_ref": { "slot": "api_key" } }`；环境变量、Header、Token 和密码正文不得进入该 JSON。`mcp_credentials` 保存引用，不保存密钥链正文。导入时先识别工具原生字段，再将已知敏感字段转换为槽位引用；无法识别敏感性时按敏感字段处理，不能因为 JSON 校验通过就允许保存。

MCP 密钥链账户使用受控格式 `mcp/{mcp_id}/{slot}/{generation_uuid}`，其中 `mcp_id` 和槽位来自数据库边界校验，`generation_uuid` 为每次设置生成的 UUID v4。MCP 与 Provider 使用不同账户前缀；凭据轮换先写入新账户并回读，再以 revision CAS 提交引用，旧账户在提交后清理，清理失败保留 pending 状态等待恢复。该账户格式不进入导出快照或日志。

#### 5.4.2 Prompt 与工具绑定

```sql
CREATE TABLE prompts
(
    id          TEXT NOT NULL PRIMARY KEY,
    name        TEXT    NOT NULL,
    prompt_type TEXT    NOT NULL,
    content     TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    source_path TEXT,
    source_hash TEXT,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE prompt_bindings
(
    prompt_id   TEXT    NOT NULL,
    tool_id     TEXT    NOT NULL,
    target_path TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    sort_order  INTEGER NOT NULL DEFAULT 0,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (prompt_id, tool_id, target_path),
    FOREIGN KEY (prompt_id) REFERENCES prompts (id) ON DELETE CASCADE
);
```

#### 5.4.3 Skills 仓库、安装与工具绑定

```sql
CREATE TABLE skill_repos
(
    id             TEXT NOT NULL PRIMARY KEY,
    repository_url TEXT    NOT NULL,
    branch         TEXT    NOT NULL DEFAULT 'main',
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    UNIQUE (repository_url, branch)
);

CREATE TABLE skills
(
    id                TEXT NOT NULL PRIMARY KEY,
    name              TEXT    NOT NULL,
    repository_id     TEXT,
    repository_path   TEXT,
    source_url        TEXT,
    installed_version TEXT,
    install_path      TEXT    NOT NULL,
    content_hash      TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    revision          INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    FOREIGN KEY (repository_id) REFERENCES skill_repos (id)
);

CREATE TABLE skill_bindings
(
    skill_id         TEXT    NOT NULL,
    tool_id          TEXT    NOT NULL,
    target_path      TEXT    NOT NULL,
    enabled          INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    sync_status      TEXT    NOT NULL DEFAULT 'pending' CHECK (sync_status IN ('pending', 'synced', 'error')),
    last_synced_hash TEXT,
    last_synced_at   INTEGER,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (skill_id, tool_id, target_path),
    FOREIGN KEY (skill_id) REFERENCES skills (id) ON DELETE CASCADE
);
```

#### 5.4.4 项目与配置快照

```sql
CREATE TABLE projects
(
    id         TEXT NOT NULL PRIMARY KEY,
    name       TEXT    NOT NULL,
    directory  TEXT    NOT NULL UNIQUE,
    revision   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE project_snapshots
(
    project_id             TEXT NOT NULL PRIMARY KEY,
    provider_snapshot_json TEXT    NOT NULL CHECK (json_valid(provider_snapshot_json)),
    mcp_snapshot_json      TEXT    NOT NULL CHECK (json_valid(mcp_snapshot_json)),
    skill_snapshot_json    TEXT    NOT NULL CHECK (json_valid(skill_snapshot_json)),
    prompt_snapshot_json   TEXT    NOT NULL CHECK (json_valid(prompt_snapshot_json)),
    revision               INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at             INTEGER NOT NULL,
    FOREIGN KEY (project_id) REFERENCES projects (id) ON DELETE CASCADE
);
```

#### 5.4.5 会话扫描与消息索引

```sql
CREATE TABLE session_files
(
    file_path        TEXT NOT NULL PRIMARY KEY,
    tool_id          TEXT    NOT NULL,
    file_size        INTEGER NOT NULL DEFAULT 0 CHECK (file_size >= 0),
    modified_at      INTEGER,
    byte_offset      INTEGER NOT NULL DEFAULT 0 CHECK (byte_offset >= 0),
    tail_fingerprint TEXT,
    last_scanned_at  INTEGER,
    index_status     TEXT    NOT NULL DEFAULT 'pending' CHECK (index_status IN ('pending', 'indexed', 'missing', 'error')),
    last_error       TEXT
);

CREATE TABLE sessions
(
    id            TEXT NOT NULL PRIMARY KEY,
    tool_id       TEXT    NOT NULL,
    source_session_id TEXT NOT NULL,
    project_id    TEXT,
    directory     TEXT,
    directory_id  TEXT,
    title         TEXT,
    source_path   TEXT    NOT NULL,
    started_at    INTEGER,
    ended_at      INTEGER,
    input_tokens  INTEGER CHECK (input_tokens >= 0),
    output_tokens INTEGER CHECK (output_tokens >= 0),
    updated_at    INTEGER NOT NULL,
    UNIQUE (tool_id, source_session_id)
);

CREATE TABLE session_messages
(
    id            TEXT NOT NULL PRIMARY KEY,
    session_id    TEXT    NOT NULL,
    sequence      INTEGER NOT NULL CHECK (sequence >= 0),
    message_type  TEXT    NOT NULL,
    content       TEXT,
    metadata_json TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    created_at    INTEGER,
    source_message_id TEXT,
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE,
    UNIQUE (session_id, sequence),
    UNIQUE (session_id, source_message_id)
);

-- 仅在 FTS5 能力探测成功后由 0002_enable_fts5.sql 执行，不属于 0001_initial.sql
CREATE VIRTUAL TABLE session_messages_fts USING fts5
(
    message_id UNINDEXED,
    session_id UNINDEXED,
    content,
    tokenize = 'unicode61'
);
```

#### 5.4.6 关联与同步约束

MCP、Prompt、Skills 的全局启用状态（存在时）与工具绑定状态共同决定是否投影；绑定表中的工具和目标路径由适配器解析，路径写入前统一规范化。Prompt 可按 `sort_order` 合并到多个工具或项目文件；`prompts.source_path`、`source_hash` 只描述导入来源，目标文件的当前哈希和同步状态统一保存于 `tool_snapshots`，按工具和目标路径分别维护。

`skill_repos` 保存启用的搜索、安装及更新来源，`skills.repository_path` 标识仓库内的 Skill 子目录，ZIP 安装可不关联仓库并使用 `source_url` 记录来源。关闭仓库不会卸载已安装 Skill。`skill_bindings` 保存目标目录及上次实际同步哈希，工具同步状态以实际目标文件的哈希为准；同一工具不得将两个 Skill 写入同一个目标目录。

项目快照的四个 JSON 字段内部均按 `tool_id` 分组，保存模式、资源 ID、顺序、工具专属配置和资源版本标识，不保存认证正文。项目引用通过应用层在删除和快照应用时检查。会话使用全局内部 `id`，原生 ID 保存于 `source_session_id`，避免不同工具的同名会话互相覆盖。

`session_messages_fts` 不是主消息表的一部分：主表在 `0001_initial.sql` 创建，FTS5 能力探测成功后再执行独立的 `0002_enable_fts5.sql`（或等价能力迁移）；探测失败时数据库仍可启动，搜索状态为 `unsupported`，不得退化为无上限的全表 `LIKE` 查询。启用后，`session_messages_fts` 与 `session_messages` 在同一批次事务中维护；消息新增、修改和删除必须同步更新 FTS 索引，更新使用 `message_id` 先删后写，禁止重复插入同一消息。中文搜索使用已验证的 tokenizer 和明确的词／前缀语义；若目标 SQLite 只提供 `unicode61` 且无法满足中文语义，则显示不支持，不宣称支持任意子串搜索。单次查询最多返回 200 条、最长执行 2 秒，单条进入 FTS 的正文上限为 1 MiB，超出上限的完整正文仍保存在 `session_messages` 但标记为不可全文检索。FTS 重建必须在独立可恢复操作中执行，不能删除主消息表。
已在其他平台启用 FTS5 的数据库迁移到不带 FTS5 的 SQLite 时，只读取主消息表并把全文搜索标记为 `unsupported`；不得因虚拟表无法打开而阻塞普通会话列表、删除和统计功能，也不得删除虚拟表或回退为无界 `LIKE`。

### 5.5 数据库迁移

当前I299通过`0010_add_config_file_ownership.sql`迁移到v10：父pending/结果tool_id允许项目NULL，每文件新增必填tool_id，保留全部旧记录、恢复点、外键与索引；单工具父归属用于回填旧文件。迁移前Online Backup的目标显式转换为DELETE日志模式、完整校验/fsync后才执行事务迁移，避免恢复候选因残留WAL/SHM被拒绝。备份候选、暂存恢复和启动补交接受v5～v10；历史v9备份重开后继续迁移，不修改历史迁移文件。I79的v9工具凭据pending规则保持。

I66 的 `0008_add_session_directory_identity.sql` 在 sessions 增加可空 directory_id、在 session_messages 增加可空 source_message_id 及会话内唯一索引，原始迁移保持不变。旧记录继续读取；原生日志消息以 uuid+blockIndex 幂等更新，未知无 ID 事件保持原顺序。启动先一致性备份再事务迁移到 v8；主库过高版本仍拒绝，数据库备份候选、暂存恢复和备份启动补交同时接受 v5～v8。

迁移规则：

1. 每个迁移使用递增版本号和单独 SQL 文件，通过 `PRAGMA user_version` 记录已提交版本；`0001_initial.sql` 只创建不依赖可选扩展的主表，FTS5 使用能力探测后单独迁移，不能因扩展缺失阻塞主数据库启动。`0006_add_usage_latency_rollups.sql` 为日归档补充首字节和有效输出速率汇总字段，`0007_add_usage_cache_unknown_rollups.sql` 补充缓存未知样本计数；从 v5/v6 恢复的数据库在启动时继续执行缺失迁移。
2. 迁移前使用 SQLite Backup API 创建数据库备份，不直接复制正在写入的 WAL 数据库主文件；备份失败则停止升级。
3. 每次迁移在事务内完成。
4. 迁移失败时回滚事务，保留迁移前备份。
5. 数据库版本高于当前程序时拒绝写入并提示升级。
6. 迁移完成后执行 `PRAGMA integrity_check`。
7. 不自动删除未知表、未知字段和未知数据。

### 5.6 索引与一致性约束

```sql
CREATE INDEX idx_tool_provider_bindings_provider_id_tool_id
    ON tool_provider_bindings (provider_id, tool_id);
CREATE INDEX idx_mcp_bindings_tool_id_enabled
    ON mcp_bindings (tool_id, enabled);
CREATE INDEX idx_prompt_bindings_tool_id_target_path_enabled_sort_order
    ON prompt_bindings (tool_id, target_path, enabled, sort_order);
CREATE INDEX idx_routing_members_tool_id_member_type_enabled_sort_order
    ON routing_members (tool_id, member_type, enabled, sort_order);
CREATE UNIQUE INDEX uidx_routing_members_tool_id_default_aggregation
    ON routing_members (tool_id)
    WHERE member_type = 'aggregation' AND is_default = 1 AND enabled = 1;
CREATE INDEX idx_request_logs_tool_id_created_at
    ON request_logs (tool_id, created_at DESC);
CREATE INDEX idx_request_logs_provider_id_created_at
    ON request_logs (provider_id, created_at DESC);
CREATE INDEX idx_request_logs_created_at
    ON request_logs (created_at);
CREATE INDEX idx_request_logs_session_id_created_at
    ON request_logs (session_id, created_at);
CREATE INDEX idx_request_logs_request_id
    ON request_logs (request_id);
CREATE UNIQUE INDEX uidx_request_logs_request_id_final
    ON request_logs (request_id) WHERE is_final_attempt = 1;
CREATE INDEX idx_usage_dedup_tool_id_semantic_id
    ON usage_dedup (tool_id, semantic_id) WHERE semantic_id IS NOT NULL;
CREATE INDEX idx_usage_dedup_attempt_id
    ON usage_dedup (attempt_id);
CREATE UNIQUE INDEX uidx_usage_daily_rollups_dimensions
    ON usage_daily_rollups (
        usage_date, tool_id, data_source, COALESCE(provider_id, ''),
        COALESCE(requested_model, ''), COALESCE(actual_model, ''), COALESCE(pricing_model, '')
    );
CREATE INDEX idx_sessions_tool_id_started_at
    ON sessions (tool_id, started_at DESC);
CREATE UNIQUE INDEX uidx_skill_bindings_tool_id_target_path
    ON skill_bindings (tool_id, target_path);
CREATE INDEX idx_backup_records_backup_type_created_at
    ON backup_records (backup_type, created_at DESC);
CREATE INDEX idx_pending_operations_tool_id_phase_updated_at
    ON pending_operations (tool_id, phase, updated_at);
CREATE INDEX idx_pending_operation_files_file_path_phase
    ON pending_operation_files (file_path, phase);
CREATE INDEX idx_operations_status_updated_at
    ON operations (status, updated_at);
CREATE INDEX idx_operations_owner_kind_owner_id_status
    ON operations (owner_kind, owner_id, status);
CREATE UNIQUE INDEX uidx_credential_pending_owner
    ON credential_pending_operations (owner_kind, owner_id);
CREATE INDEX idx_config_operation_results_cleanup_status
    ON config_operation_results (cleanup_status, completed_at);
```

日汇总的可空维度使用表达式唯一索引，使未知 Provider 或模型也只能形成一个分组；数据仍以 `NULL` 表达未知，空字符串只用于索引归一化。写入边界拒绝空 ID，空模型名转换为 `NULL`。`request_id` 和 `attempt_id` 使用全局内部 ID，不直接复用可能在不同工具间冲突的原生 ID。

唯一索引保证聚合默认项最多一个；至少一个默认项、默认项有效、成员与工具绑定一致等跨表规则由服务层在事务内校验。禁用或移除默认项时必须同时选择替代项，或退出聚合模式。配置绑定、别名、文件快照、配置版本、操作结果和 pending 完成状态在同一事务提交；用量明细、去重映射和扫描游标也在同一事务提交。清理计划只允许删除仍由该操作创建且哈希／路径／密钥引用均可核实的临时文件和操作级回滚点，不清理首次写入备份或路由接管恢复点。

## 6. 系统密钥链

### 6.1 引用格式

```text
Service: agent-dock
Account: provider/{provider_id}/{credential_kind}/{credential_generation}
```

`credential_generation` 为每次写入新建的随机唯一标识，更新凭据时不覆盖当前密钥链条目。MCP 和同步服务凭据也使用 `CredentialRef`，所有者命名必须包含资源类型和稳定 ID，不能借用无关 Provider ID。数据库中的 `credential_kind` 固定为 `api_key`、`oauth_access_token`、`oauth_refresh_token`、`custom_header`；路由 token 使用独立的 `route-token` 密钥链槽位，但不作为 Provider 或 MCP 的凭据类型。未声明槽位的认证字段拒绝写入。

路由入口令牌使用独立的密钥链槽位，账户名为 `route/{tool_id}/{generation}`，每个工具一个当前引用；它与 Provider 凭据不可互换。工具契约支持 Header 时使用 `header_token`，只能写入契约声明的 Header；工具不支持自定义 Header 但有原生 API Key 槽位时使用 `api_key_token`；两者都不支持时只能使用 `loopback_untrusted`，必须用户明确启用并展示本机进程可伪造请求的风险。

非敏感 JSON 中的凭据引用须有类型化表示，区分字面值与引用，不使用字符串猜测替换。数据库与密钥链不是同一个事务，所有新增、轮换和删除均按第 6.3 节的日志式补偿流程执行；禁止先删除旧凭据再确认新引用已提交。

### 6.2 抽象接口

```rust
pub struct CredentialRef {
    pub service: String,
    pub account: String,
}

pub trait CredentialStore {
    fn get(&self, reference: &CredentialRef) -> Result<SecretValue, CredentialError>;
    fn set(&self, reference: &CredentialRef, value: &SecretValue)
           -> Result<(), CredentialError>;
    fn delete(&self, reference: &CredentialRef) -> Result<(), CredentialError>;
}
```

实现：

- Windows 使用 Windows Credential Manager。
- macOS 使用 Keychain。
- Linux 使用 Secret Service。
- 密钥链不可用返回 `CredentialUnavailable`，禁止降级到 SQLite 或普通文件。
- 日志只能记录凭据引用、类型和操作结果，不能记录实际内容。
- 配置导出不包含凭据正文，只保留非敏感内容与凭据引用。

### 6.3 数据库与密钥链的更新协议

凭据更新按所有者串行处理，使用“先写新引用、再切换数据库引用、最后清理旧条目”的前滚流程：

1. 校验所有者、凭据种类及引用权限；生成新的 `credential_generation`，在 `credential_pending_operations` 中提交旧引用、新引用和操作 ID。此时数据库正式凭据引用仍指向旧条目。
2. 将新凭据写入新密钥链引用。凭据正文只短暂存在于内存和系统密钥链；写入结果不确定时先按新引用回读核验，不重写旧条目。
3. 确认新引用均可读取后，在单个 SQLite 事务中创建或更新所有者及凭据引用，并将 pending 阶段改为 `database_committed`。OAuth Token 对必须作为同一组完成此事务。删除操作的新引用为空，事务中解绑并删除已通过引用检查的所有者，随后才清理旧密钥链条目。
4. 数据库提交后删除旧密钥链条目；删除失败不回滚已提交的新引用，保留 `cleanup_required` 记录并重试清理。清理完成后删除 pending。

启动恢复按数据库当前引用、新旧引用是否可读和 pending 阶段判定：数据库仍指向旧引用且新条目完整时，可重放引用切换；新条目不完整时保持旧引用有效，清除新条目只能在确认它未被数据库引用后进行；数据库已指向新引用时只重试旧条目清理。密钥链不可访问或状态无法证明时标记 `recovery_required`，禁止猜测、删除或明文降级，并提示用户重新认证。Provider 删除须先将引用解绑意图写入同一日志，不能依赖 SQLite 外键级联后再猜测密钥链中应删除什么。

OAuth 刷新使用相同协议，按账号凭据组加锁并基于当前引用做比较后交换；并发刷新只允许一个结果成为当前引用，过期刷新结果不得覆盖较新的 Token。上游可能在刷新成功时撤销旧 Refresh Token；若响应丢失或进程在保存新 Token 前崩溃，日志式补偿也无法重建未保存的 Token，必须标记认证状态待确认并按已核实账号契约要求重新认证，不盲目重试刷新。凭据命令的成功语义以数据库当前引用可从密钥链读取为准；旧条目清理失败作为可见的待清理状态，不误报新凭据未生效。

## 7. Provider 模型与预设

### 7.1 Provider 统一模型

```rust
pub struct Provider {
    pub id: String,
    pub name: String,
    pub name_zh: Option<String>,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub credential_ref: Option<CredentialRef>,
    pub models: Vec<ProviderModel>,
    pub capabilities: ProviderCapabilities,
    pub enabled: bool,
    pub sort_order: i32,
}
```

Provider 的非敏感设置保存在 SQLite，`credential_ref` 由 Repository 根据 `provider_credentials` 的主认证类型组装，Key 再由密钥链读取；Refresh Token 等辅助凭据按类型单独查询，不重复保存引用。协议和地址不能为空；自定义 Provider 必须至少提供地址、协议和模型。

I131 实施合同（2026-10-19，编码前登记，P1/P3/P14）：Provider 新增、只读详情和编辑分别使用 `/providers/new`、`/providers/:providerID` 与 `/providers/:providerID/edit` 真实 Hash 路由。详情/编辑通过现有 `provider_get` 按 ID 精确读取，不依赖列表分页或搜索；非法/缺失/归属不符与加载失败明确显示，旧读取回调不覆盖其他页面。复用现有第三方 shadcn/ui 表单、非敏感字段和差异展示，不增加凭据输入或工具文件发布。保存仍经类型化 API 调用现有 create/update 服务及 SQLite CAS；同一版本和补丁重试复用原操作 ID，修改请求则换 ID，错误保留草稿和原版本，重载先确认丢弃。提交期间锁定重复调用、离页、重载与正常关闭；成功后清除草稿/忙碌守卫并替换到详情，重新读取实际状态。浏览器历史、导航和窗口离开复用现有统一守卫。原概览新增入口和旧 new-provider 导航意图转向新路由；列表分开提供详情/编辑。此项不改变生产路由资格或外部工具兼容范围，验证结果另记交付记录。

I131 交付记录：独立页面、精确读取、CAS/原请求重试与草稿守卫已接通；14项后端回归、构建、22项浏览器替身交互、19项协议检查页面回归和12组布局通过。表单帮助标签及浅色差异文字对比度已修复；真实桌面/账号及跨平台未验证，整项状态保持，见[Provider 编辑独立路由](验证/2026-10-19-Provider编辑独立路由.txt)。

### 7.2 Provider 预设范围

内置：

- 官方 Provider。
- Anthropic Messages 通用 Provider。
- OpenAI Chat Completions 通用 Provider。
- OpenAI Responses 通用 Provider。
- Gemini Native 通用 Provider。

具体服务清单及更新规则见第 20.2 节。其他服务使用“自定义 Provider”接入，不因为没有预设而限制使用。当前预设目录由后端编译期固定为非敏感模板，查询只返回模板字段；用户明确确认后才复制为新的 Provider 写入 SQLite，凭据不会随模板写入，创建后的 `verification_state` 保持 `unverified`。预设应用使用 operation ID 幂等，未知预设和非法输入拒绝，不把模板存在当作版本、协议或路由兼容性证据。

I359 预设更新合同（2026-10-28，P1/P2/P14，编码前登记）：仅使用编译期非敏感模板，不新增网络来源或兼容性声明。模板种子版本从 0 开始；新建时在现有 providers.metadata_json 的 presetSource 中保存格式版本、预设 ID、种子版本、原始模板和用户字段集合，与 Provider/操作收据同事务提交。历史无来源记录、自定义和导入对象不猜测模板归属。普通编辑将实际改变的模板字段永久标记为用户来源，即使以后改回原值也不重获系统来源；更新前还比较当前值与旧基线以保护记录外漂移。enabled、sort_order、凭据、核验状态和价格不属于模板更新字段。

预览只读返回原/新种子版本、七个模板字段的当前值/候选值/来源和摘要；确认携带 Provider 修订、预览摘要、原操作 ID 及明确确认。仅允许递增模板版本，同版本内容漂移或版本降级拒绝；事务内重新计算预览，摘要/修订变化停止。只更新仍为系统来源的字段，并保留用户字段；Provider 原有模型引用、凭据待恢复、核验撤销和 CAS 门禁继续生效。来源、Provider 变更及幂等收据同事务完成，失败全部回滚。普通 Provider 导出与 ADSN 导出省略此本机来源元数据，未知元数据继续拒绝，不能阻断合法预设的配置快照。验收覆盖局部字段更新、编辑后改回保护、无来源/同版本/降级、预检漂移、模型引用冲突、提交失败及原 ID 重放；真实账号与原生投影不在本合同新增范围。

I359 的本地实现与验证证据见[Provider 预设来源与安全更新](验证/2026-10-28-Provider预设来源与安全更新.txt)。I359 交付时模板全为种子 0，递增版本仅以测试夹具验证；后续目录变化及真实桌面证据按独立交付记录维护。

I360 DeepSeek 模板更新合同（2026-10-28，P1/P2/P14，编码前登记）：以当日公开官方首次调用页 `https://api-docs.deepseek.com/zh-cn/` 与模型定价页 `https://api-docs.deepseek.com/zh-cn/quick_start/pricing` 为目录来源，仅将 DeepSeek 编译期模板模型从 `deepseek-chat/deepseek-reasoner` 更新为 `deepseek-flash/deepseek-v4-pro`，种子递增至 1。保持名称、OpenAI Chat 协议、地址、认证类型及其他预设不变；文档宣称的其他协议与功能不自动纳入路由兼容范围。人民币及峰谷定价不转换为未经核实的固定美元价格。

保留不可变种子 0 完整模板，专用于历史普通新增请求摘要的只读收据重放，不从新模板反推旧请求，不补写无来源连接；I359 新创建收据仍按预设应用语义跨种子重放。验收样例包括正式服务种子 0→1、用户模型保留、旧模型仍被工具引用时全事务拒绝、创建收据跨种子重放与重启持久化。桌面升级优先使用更新前真实构建创建连接，再用更新后构建检查/确认，不把数据库夹具称为旧版真实创建。未提供账号，不发起上游请求，不改变原生投影或凭据，不据公开模型目录提升连接核验状态。失败返回既有稳定错误，来源与收据不部分提交；实际结果另记交付记录。

I360 实施证据见[DeepSeek 模板更新与桌面升级](验证/2026-10-28-DeepSeek模板更新与桌面升级.txt)。正式目录、历史摘要与 Windows 真实旧版→新版页面更新/冲突/冷启动子范围已验证；Provider 回归 115 项及便携元数据 20 项通过。其他预设、真实账号/协议/原生投影和跨平台仍未核实，不提升整项验收状态。

### 7.3 Provider 删除规则

删除前必须检查：

- 是否是单 Provider 工具当前生效项。
- 是否是 Routing 当前路由项。
- 是否是 Aggregation 默认 Provider。
- 是否被项目快照引用。
- 是否存在故障转移或聚合队列引用。

当前生效 Provider 必须先切换到其他 Provider 后才能删除。

### 7.4 账号认证与路由资格

官方 API 服务与官方订阅账号分开处理。ChatGPT、GitHub Copilot、Grok 等不同账号分别建立 Provider，OAuth Access Token 与 Refresh Token 按凭据类型保存在密钥链，账号切换不覆盖其他账号的凭据。

认证方式、主凭据类型和路由资格属于独立的类型契约。v1 默认认证类型为 `api_key`、`oauth`、`custom_header`、`none`，路由资格为 `allowed`、`denied`、`unknown`；凭据存在不等于已验证，资格未知时不得按已通过显示。`category` 描述来源分类，不能同时承担账号类型与路由资格判断。

官方 API Provider 按其协议能力接入路由；官方订阅账号默认禁止路由及聚合。Codex 官方账号只有在对应版本的认证与协议兼容性明确后才能接管，不根据 Provider 名称或 `category` 字段直接放行。未确认兼容的账号配置不得显示为已通过连接或路由验证。

I128 实施合同（2026-10-19，编码前登记）：Provider 的分类、协议、Base URL 或认证类型任一变化时，普通编辑、四类快照替换及完整便携元数据导入均须在原事务内将 `route_eligibility` 设为 `unknown`、`verification_state` 设为 `unverified`，并清空 `verified_at` 和 `verification_source`。凭据引用代际实际变化（含设置、轮换、清除与中断后前滚）在引用提交的同一事务执行相同失效；准备、暂存、失败回滚及未改变引用的清空操作不提前撤销旧证据。仅名称、中文名、排序或模型描述变化不撤销 Provider 连接核验；这不授予新增模型协议能力。CAS 冲突、后续模型写入或外层提交失败须连同失效一起回滚。已选中的在途请求仍按原冻结上下文结束，此规则约束提交后的新选择，不声称撤销已发出的网络请求。已有队列和别名保留，下一次运行时选择必须拒绝已失效成员；GET 可达性测试不能重新授予资格。本项不开放生产资格授予、工具接管或订阅账号兼容性，结果另记验收记录。

I128 升级恢复补充：旧版本已提交新凭据引用、但仍处于清理阶段的计划，在核对现存引用与原计划一致后，也须随清理收据原子撤销旧代际核验。清理失败继续保留 pending；成功后不再反复撤销后续独立核验。失效辅助写入在状态已为 unknown/unverified 且无来源时不重复更新行。

I130 实施合同（2026-10-19，编码前登记，P1/P3/P5/R2/R11）：新增真实 Provider 协议检查，输入为操作 UUID v4、Provider ID/期望版本、该 Provider 已登记模型、5～120秒总预算和明确确认。API Key/无认证使用当前路由相同认证方式，OAuth/自定义Header明确不支持。按所选协议发送固定最小文本的普通与流式两次生成请求，每次输出预算128 Token、每份正文最多1 MiB；不做自动重试或自动切换，可能计费，取消不能撤回服务端已执行请求。请求前复用I129逐次DNS固定和许可，读取凭据前后及两次请求之间复核Provider版本、模型、引用、pending与网络许可。普通响应须有实际文本，流式须有实际文本及协议终止，HTML/错误对象/截断/超限不得显示通过；输出正文、认证值、原始上游错误不落库或返回前端。

检查是独立诊断证据，不更新route_eligibility/verification_state/verified_at/verification_source，也不声称覆盖其他模型、工具、图片、思考或账号资格。检查结果不代表生产路由资格授予已实现，R11仍待后续账号及能力证据编排。通用operations以config_publish/provider所有者登记该配置检查，cursor.action=provider_protocol_probe，保存哈希、请求、进度及无正文结果；不新增平行数据库或误用quota/sync类型。相同操作参数重放只返回既有任务/历史结果，参数变化拒绝；每Provider只允许一个活动任务，全局最多4个，Provider删除/编辑可继续，但检查观察到版本或凭据变化即失败且不覆盖新配置。结果提交失败保留活动任务，显式查询不可误报成功；下次启动将活动检查分类为interrupted/cancelled，绝不自动重发计费请求。主窗口才可启动/读取专属结果，现有operation_cancel提供安全取消，最终结果提交与取消竞争在SQLite事务内决议。独立/providers/check路由使用第三方shadcn/ui，深链接操作ID、状态轮询、取消、刷新/重载查看和草稿离页保护均接真实类型化API。

I130 补充：Gemini 的 thought 文本不能代替基础输出文本；没有实际回答文本的普通/流式响应不通过。最后一次基线核对之后或已发送请求上的并发变更不能撤回上游副作用，遵循原总预算/取消边界；检查结果只陈述被冻结连接版本的观察。实施结果与限制见 [Provider 协议检查](验证/2026-10-19-Provider协议检查.txt)，不据此解除 D03/D16。

### 7.5 Provider 地址与 SSRF 边界

`base_url` 是用户可导入的外部输入，保存和每次请求前都必须解析为绝对 `http` 或 `https` URL：禁止 userinfo、片段、嵌入凭据、非标准协议和无法规范化的主机名；端口和路径按 URL 解析器规范化后再校验。默认拒绝回环、链路本地、私网、云元数据地址及 DNS 解析到这些地址的主机；`category = local` 只有在用户显式开启“允许本机／私网 Provider”后才能放行，并在 Provider 和路由页面显示该风险，Unix socket 等非 HTTP 入口不由通用 Provider 支持。

Reqwest 默认不跟随重定向。契约若明确允许重定向，最多跟随 3 次，每一跳重新解析 DNS、执行私网策略并校验端口；跨主机或协议降级时丢弃 Authorization、API Key 和自定义认证 Header，不能把凭据转发到新主机。代理只使用应用显式配置，不读取未经确认的 `HTTP_PROXY`／`HTTPS_PROXY` 环境变量；连接、解析和重定向失败分别映射为稳定错误并记录脱敏主机类别。该策略同样适用于余额、同步和 CLI 下载请求。

I129 实施合同（2026-10-19，编码前登记，补充 §7.5）：Provider 连接测试与路由每次上游尝试均先解析目标 URL、通过 Platform DNS 解析并核对全部候选地址，然后把同一地址集固定到本次 Reqwest 客户端；禁止环境代理、自动重定向及底层自动重试。全局 `allowLocalProvider` 默认 false、只存本机设置且不随配置快照导入；只有分类为 local 且用户显式保存开启后，才允许回环、RFC1918 和 IPv6 ULA。即使开启也拒绝未指定、链路本地、组播、广播、保留/转换/文档网段以及已知云元数据地址；IPv4-mapped IPv6 按映射后的 IPv4 判定。DNS 空集、超16地址、混入被拒地址或设置无法读取时不发请求、不读密钥链。每次尝试独立解析，保留主机名/TLS校验，不通过改写为IP或关闭TLS核验绕过。策略关闭后阻止新的尝试，在途已发请求按原取消/超时结束；不撤销已有资格、不自动切换工具。连接测试在DNS前及读取凭据后复核Provider版本/凭据pending，拒绝跨版本混用旧URL与新凭据；可达性不授予路由资格。旧设置及false请求的序列化/操作哈希兼容，正常CAS、草稿与保存反馈不变。Provider列表及路由页面明确显示本机网络许可状态，设置用现有第三方shadcn/ui显式勾选并说明凭据将发往所配服务。本项是协议资格入口开放的前置条件，不以该传输改造冒充资格授予或全范围兼容完成。

I129 撤销边界补充：路由在 DNS 完成后及凭据读取后核对本机许可，连接测试在最终发送前同时复核 Provider 版本、许可和凭据 pending。准备期间观察到许可变化返回 conflict，不发送该次请求；并发发生在最后核对之后或已经发送的请求仍按原取消与超时边界结束，不声称能撤回已发送凭据。拒绝的初次准备不登记物理发送尝试；失败转移后续准备拒绝沿用既有逻辑请求终结规则。

I129 协议 URL 边界：安全客户端按已校验的用户 Base URL 解析并固定主机地址；上游请求地址只在同一 URL 对象上设置适配器生成的路径/查询，不改变 scheme/host/port。用户基址中的查询串仍拒绝，Gemini 流式的 alt=sse 由适配器生成并保留，不能把受信任协议查询参数当作用户凭据查询串拒绝。

I129 实施结果另见 [Provider 出站网络边界](验证/2026-10-19-Provider出站网络边界.txt)；许可开关不改变协议或账号资格门禁。

## 8. 工具配置适配器

### 8.1 静态适配器接口

```rust
pub trait ToolConfigAdapter {
    fn tool_id(&self) -> ToolId;
    fn detect(&self, paths: &AppPaths) -> DetectResult;
    fn read(&self, paths: &AppPaths) -> Result<ToolSnapshot, ConfigError>;
    fn import_provider(
        &self,
        snapshot: &ToolSnapshot,
    ) -> Result<ProviderDraft, ConfigError>;
    fn build_patch(
        &self,
        current: &ToolSnapshot,
        projection: &Projection,
    ) -> Result<ConfigPatch, ConfigError>;
    fn validate_projection(
        &self,
        before: &ToolSnapshot,
        after: &ToolSnapshot,
        projection: &Projection,
    ) -> Result<(), ConfigError>;
}
```

`Projection` 是 Direct、Routing、Aggregation 的判别联合，包含 Provider、工具绑定、路由入口和模型映射；适配器按允许字段合并公共 Provider 与该工具的配置差异。三种模式都经过同一 `build_patch` 和 `validate_projection`，不得通过绕过验证的专用写入函数投影路由 token 或聚合别名。补丁应用后必须重新解析文件，再由 `validate_projection` 验证未知字段、受管字段、凭据槽位、路径和格式。

通过静态 `match` 注册适配器，不使用运行时动态加载：

```rust
pub fn adapter(tool_id: ToolId) -> &'static dyn ToolConfigAdapter {
    match tool_id {
        ToolId::ClaudeCode => &CLAUDE_ADAPTER,
        ToolId::Codex => &CODEX_ADAPTER,
        ToolId::GeminiCli => &GEMINI_ADAPTER,
        ToolId::GrokBuild => &GROK_ADAPTER,
        ToolId::ClaudeDesktop => &CLAUDE_DESKTOP_ADAPTER,
        ToolId::OpenCode => &OPENCODE_ADAPTER,
        ToolId::OpenClaw => &OPENCLAW_ADAPTER,
        ToolId::Hermes => &HERMES_ADAPTER,
        ToolId::Pi => &PI_ADAPTER,
        ToolId::MiniMaxCode => &MINIMAX_CODE_ADAPTER,
    }
}
```

每个注册实例返回唯一且匹配的 `tool_id`，独立声明路径、字段映射和能力。共存式工具可以复用内部解析逻辑，但不共用一个无法区分工具身份的静态实例；工具 ID 以第 22.3 节枚举为准。认证正文由应用服务从密钥链读取并在原生投影边界短暂注入，不要求适配器自行访问密钥链。

### 8.2 配置格式处理

- JSON 使用 `serde_json::Value` 和明确 KeyPath，只修改已知路径。
- TOML 使用 `toml_edit`，保留注释、顺序和未管理字段。
- YAML 用于 MCP 等配置，修改管理节点，保留未知节点。
- dotenv 按行查找 Key，保留注释、空行和未知环境变量。
- 解析失败必须在写入前返回错误。
- 未知字段和用户自定义配置默认保留。

“保留”按格式区分：JSON 承诺未受管字段的语义，不承诺空白和键顺序；TOML 按 `toml_edit` 的受支持能力保留注释和格式；YAML 承诺未知节点语义，不默认承诺注释或原始排版；dotenv 保留未改写行。v1 默认拒绝 JSONC、YAML 标签和无法验证的特殊值；只有工具契约显式声明解析器和夹具后才允许写入，不静默转成丢失语义的普通结构。

当前通用字段合并实现位于 `config/writer.rs` 的 `merge_managed_fields`：它只接受契约声明的非 secret KeyPath，校验重复路径、值大小、URL 协议和根节点类型，再按 JSON/TOML/YAML/dotenv 分别生成新字节；dotenv 的单行范围与保留规则见 I61，secret 字段固定返回不支持错误。该函数不持有路径锁、不创建恢复点、不执行文件发布，未核实工具契约时不得从 Command 暴露或调用原子发布管线。字段合并夹具和失败边界见交付记录中的“受管配置字段合并引擎”证据。

### 8.3 单 Provider 切换与多 Provider 共存

单 Provider 工具：Claude Code、Claude Desktop、Codex、Gemini CLI、Grok Build。切换时只写一个当前 Provider 的投影。

共存式工具：OpenCode、OpenClaw、Hermes、Pi、MiniMax Code。新增或编辑 Provider 时将该 Provider 合并到工具配置的受管节点，不删除其他 Provider。

### 8.4 版本化投影契约

每个适配器必须维护第 22.7 节格式的可审查投影契约，并为支持的工具版本分别核实；未验证的工具版本只允许读取或显示“兼容性待核实”，不得显示同步成功。契约至少逐项记录：

| 契约项 | 必须说明的内容 |
| --- | --- |
| 身份与版本 | 工具 ID、已核实版本范围、版本识别来源、适配器契约版本及不支持版本的行为 |
| 路径与格式 | 各平台的原生配置路径、项目级覆盖路径、路径发现优先级、文件编码与格式变体 |
| 受管字段 | Direct／Routing／Aggregation 各模式的精确字段路径、类型、必填条件、认证投影位置及所有权边界 |
| 未知内容 | 未知字段和格式注释的保留承诺；无法保真时的拒绝条件；受管字段与用户自定义值冲突时的提示和处理 |
| 缺失与损坏 | 文件不存在、有效空配置、必填字段缺失、语法损坏、版本不兼容分别采取的只读、初始化或拒绝策略 |
| 共存资源 | MCP、Prompt、Skills 的稳定身份、匹配优先级、受管归属标记、禁用与删除边界 |
| 生效条件 | 修改后是否需要重启目标工具、是否有可验证的运行时状态来源；无可靠信号时明确标记“运行时未确认” |
| 验收依据 | 官方文档或对应版本源码路径、样例文件、字段级差异测试和最后核实状态 |

配置文件缺失与配置损坏不得合并处理：只有契约明确支持的首次初始化操作才能从版本化最小模板创建文件；普通读取不创建空文件。语法损坏、关键结构不兼容或无法区分用户配置与受管字段时停止写入，保留原字节并提示导出／人工修复。可选字段缺失只有在契约明确了默认语义时才补齐。JSON 对未知字段的语义保留不等于格式字节保留；各格式的具体保证遵循第 8.2 节。

契约用固定样例建立测试夹具，每个支持版本至少验证 Direct、Routing、外部未知字段保留、字段缺失和格式损坏。工具升级导致结构变化时先新增契约版本和夹具，再开放写入；不能依赖“解析成功”推断结构兼容。

### 8.5 首次发现与导入

工具发现和读取默认只读，不改变工具文件或创建认证文件。首次启动显示发现的路径、版本、解析结果及可导入受管字段，用户选择导入后才保存 Provider／资源。只导入已核实且可识别的字段，未知字段继续留在工具文件中；损坏、版本未知、多个配置来源冲突或账号认证归属不明确时提供原路径和错误，不把空值写入数据库作为成功导入。

只读配置快照通过 `tool_read_config` 返回。调用方只提供 `tool_id`，后端按当前平台契约解析实际文件并在读取前计算内容哈希；不存在、链接、不可访问、超出 64 MiB 或格式不受支持时返回稳定错误。快照只包含契约声明的受管字段，字段值以规范化文本返回；`value_type = secret` 的字段只返回 `<secret>` 和 `redacted = true`，未知字段、原始认证内容和完整文件字节不跨越 IPC。由于版本和写入字段仍可能未核实，快照始终标记 `read_only = true` 并保留原因，不能据此解除生产写入门禁。

导入凭据使用第 6.3 节协议；所有新凭据条目可读后，将资源、凭据引用和 `last_imported_at` 在同一数据库事务提交。首次导入成功不等于工具已由 Agent Dock 接管，也不将 `sync_status` 设为 `synced`，只记录观察结果；只有首次明确发布操作才能创建必要恢复点、确认受管归属并更新工具绑定。重复导入依据工具、规范化源路径、受管字段身份和已保存映射去重；同名 Provider 或 MCP 仅作为候选，不能据名称直接覆盖。导入过程中文件哈希变化则重新读取并提示差异，不将锁前的观察结果当作当前配置。

## 9. Provider 切换与安全写入

### 9.1 切换流程

```mermaid
sequenceDiagram
    participant UI
    participant Service
    participant DB
    participant Adapter
    participant FS
    UI ->> Service: provider_switch(tool, provider)
    Service ->> FS: 锁定规范化目标路径
    Service ->> DB: 协调恢复相关待完成操作并读取绑定
    Service ->> FS: 重新读取配置与哈希
    Service ->> Adapter: 构造受管字段补丁
    Adapter -->> Service: ConfigPatch
    Service ->> DB: 登记 preparing、目标状态及临时／恢复点路径
    Service ->> FS: 创建并校验所需恢复点
    Service ->> DB: 登记已验证恢复点索引
    Service ->> FS: 创建受保护临时文件并 sync_all
    Service ->> DB: 确认全部临时内容，将操作置为 prepared
    Service ->> FS: 再次核对原文件哈希，逐文件发布并读回
    Service ->> DB: 同一事务更新绑定、快照、操作结果并清理 pending
    Service -->> UI: 返回已提交或待恢复的操作结果
```

箭头表示操作顺序，不表示数据库能够原子提交文件系统变更。任一阶段失败均按第 9.3 节报告实际发布状态。

### 9.2 切换步骤

1. 获取工具级锁，解析实际目标路径，再按固定顺序获取所有目标文件锁；工具级锁不能替代共享目标文件锁。具体锁和路径规则按第 22.8 节执行；锁在备份、准备、发布、数据库提交或恢复状态登记完成前不释放。
2. 先恢复与这些目标相关的待完成操作，再读取当前绑定与文件；恢复改变文件后重新读取，不使用锁前快照。
3. 读取原始字节并计算 SHA-256；原文件不存在时以明确的不存在状态记录，不用空文件哈希替代。
4. 解析配置并验证格式、必要字段和目标可写性；创建文件时检查父目录。
5. 从数据库读取目标 Provider、工具绑定和所需密钥链凭据，在投影边界构造受管字段补丁。
6. 计算目标内容和目标哈希；内容相同则核实实际文件后只更新对应状态，不重写文件。
7. 为所有目标分配同目录唯一临时路径和所需恢复点路径，将完整操作、期望配置版本、写前／目标哈希、目标数据库状态及这些路径以 `preparing` 状态登记到待完成表。登记不含凭据正文。
8. 创建并校验恢复点，再登记备份索引：首次改写创建原始恢复点，每次进入路由创建本次接管恢复点，当前操作为现有文件保留回滚依据。含凭据原文件按第 19 章加密；原文件不存在则记录该状态。任一所需备份失败时不发布目标文件。
9. 以限制性权限创建临时文件，写入并 `sync_all`；读取校验临时文件哈希，全部确认后将操作置为 `prepared`。创建后立即失败的文件仍有所属操作，不能成为无索引的明文遗留物。
10. 发布前重新读取目标并核对写前哈希。检测到外部变更且尚无文件发布时，只有可安全合并才重算，最多三次；先安全清理仍归本操作的旧临时文件，再更新 pending 中的写前／目标哈希和新路径，重新准备临时文件。清理或登记失败则停止，不沿用旧目标。
11. 根据第 9.4 节执行新建或替换。已有文件发布后检测到其他目标冲突时，不把整个操作回报为未发布，按第 9.3 节保留实际状态。
12. 全部文件发布成功并读回校验后，以 `expected_revision` 做比较后更新，在同一数据库事务提交绑定、模式、别名、快照和操作结果并清理 pending；提交失败保留恢复依据。
13. 清理仍归本操作的无用临时文件并释放锁，返回完整成功、发布前失败或待恢复结果。

哈希核对与文件发布之间仍存在不参与锁协作的外部写入窗口；原子替换只保证单个文件发布完整性，不等于条件写入或跨文件事务。平台锁和无法协作的外部写入边界按第 22.8 节执行；检测到窗口内变化即进入 `external_modified`，不能宣称能够阻止所有外部修改。

### 9.3 外部修改检测与异常恢复

待完成记录中的 `before_hash = NULL` 表示发布前原文件不存在；`after_hash` 为预期目标内容哈希，临时文件必须实际校验后才能发布。`phase` 是进度提示，恢复以目标与临时文件实际状态为依据，不能只信该标记。

| 失败阶段 | 目标状态与报告 | 恢复规则 |
| --- | --- | --- |
| 尚未发布任何文件 | Agent Dock 未改变目标文件；外部编辑保持原样 | 清理已确认归本操作的临时文件，结束未发布操作；清理失败保留记录与指引 |
| 已发布部分文件 | 明确列出已发布和待发布目标，不报告完整成功 | 保留 pending、恢复点和目标状态，按下述哈希规则恢复 |
| 全部发布但数据库提交失败 | 文件可能已是目标版本，数据库仍是旧状态 | 核实所有文件后补交数据库状态，不重复覆盖 |
| 与写前、目标哈希均不匹配 | 存在外部冲突或未知状态 | 保留当前文件与待完成记录，提示重新加载或明确的恢复选择，不自动覆盖 |

启动或再次写入前按第 9.5 节逐文件核对并决策；临时文件缺失、损坏、权限不满足或备份不可用时，不从哈希推测目标正文，也不重新读取已改变的凭据生成旧操作。清理临时文件前必须验证所属路径、类型和内容；无法证明归属时保留记录与指引，不按文件名通配删除。

不承诺多文件失败后所有文件字节都未变化；承诺发布前失败不修改目标、已发布状态可识别、恢复依据不丢失，无法安全恢复时停止自动覆盖。

I54 将每次已接受的重算结果作为独立活动恢复基线：本次 before/after 哈希和加密回滚点在暂存之前登记，首次恢复点持续保留；回滚恢复本次基线，因此保留已接受的外部未知字段修改。完整受管字段（含秘密）变化、重算预算耗尽、备份或检查点失败时停止，不以脱敏后的相同显示值判断凭据未变。

### 9.4 原子发布与权限

Windows 已存在目标：同目录以 `CREATE_NEW` 创建临时文件，在写入正文前设置符合目标保护要求的 ACL，写入和刷新后使用 `ReplaceFileW` 或经验证的等价方式发布。不能只在发布后设置权限。

Windows 首次创建：目标不存在时使用不覆盖式新建发布，并事先确定新文件 ACL；不将替换已有文件的 API 当作新建保证。目标在发布窗口出现时返回 `external_modified`，不能覆盖期间新出现的未知文件。

macOS/Linux：同目录以排他方式创建临时文件；含凭据文件从创建起使用 `0600`，写入并 `sync_all` 后按已确认的新建／替换规则发布，需要持久化目录项时同步父目录。普通 `rename` 不提供基于旧内容哈希的条件替换保证。

替换失败时保留已登记的临时文件与恢复记录；清理只处理可证明属于该操作的文件。文件不存在、为空、为链接或被外部替换属于不同状态，处理和测试须分别覆盖。

### 9.5 发布状态机与数据库提交边界

单个配置操作的权威状态分为：

| 状态 | 含义 | 允许的后续状态 |
| --- | --- | --- |
| `preparing` | 已登记完整清单，正在生成和校验恢复点及临时内容，禁止发布目标文件 | `prepared`、`recovery_required`；未发布且安全清理后结束 |
| `prepared` | 完整目标清单、目标数据库状态、回滚点及临时内容均已登记和校验，尚未发布文件 | `publishing`、`recovery_required` |
| `publishing` | 至少一个文件可能已发布；逐个文件状态只作提示，实际状态必须读回核验 | `files_published`、`recovery_required` |
| `files_published` | 所有目标文件读回后均匹配 `after_hash`，数据库目标状态尚未确认提交 | 数据库事务成功后清理 pending；提交失败保持此状态重试 |
| `rolling_back` | 用户选择的回滚意图已持久化，按恢复点逐文件恢复发布前状态 | 全部恢复校验后提交 `rolled_back` 结果；失败进入 `recovery_required`，保留回滚方向 |
| `recovery_required` | 文件、临时内容、备份、权限或外部修改使自动继续不安全 | 仅在重新核验后转入可恢复状态，或由用户选择修复／放弃 |

数据库提交只在所有目标文件已发布并读回匹配后开始；同一 SQLite 事务比较 `expected_revision`，更新受本操作管理的绑定、模式、快照和相关别名，递增配置版本、写入 `config_operation_results` 并删除 pending。任何一步失败均回滚整个数据库事务，不能出现绑定已提交而同事务 pending 删除失败的半提交。该事务不覆盖文件系统操作，提交失败时文件仍可能是目标版本，必须保留原先已持久化的 pending。

SQLite 提交结果返回前进程可能崩溃；恢复先检查 `config_operation_results`：已有结果则只做安全清理和状态重新核实，不重放旧配置；没有结果则以文件状态及期望版本决定是否补交。数据库不可用时不得用 UI 缓存猜测提交成败。仅在结果事务成功且快照记录了实际读回哈希后返回 `committed`；该结果说明配置已保存，外部工具是否加载另行确认。

启动恢复逐个目标读取实际文件，并将其状态分类为 `before`、`after`、`missing` 或 `conflict`：

- 全部为 `before`，且完整有效的目标临时文件、恢复点和源版本仍在：可继续发布；若临时内容不完整且没有文件发布，则清理本操作临时文件、持久化 `not_published` 结果和清理计划后结束。
- 全部为 `after`：只重放目标数据库事务，不重写配置文件。
- `before` 与 `after` 混合：仅当所有未发布目标都有哈希匹配的临时文件、回滚点有效且无冲突时前滚；否则保留现状并进入 `recovery_required`。
- 任一目标为 `conflict`，或目标文件／备份／权限无法核实：不自动覆盖、不自动回滚用户当前内容；保留 pending 和所有可用恢复点，要求重新加载或显式修复。
- 原文件不存在（`before_hash = NULL`）且当前文件仍不存在时归类为 `before`；如果目标文件已存在，只有哈希匹配 `after_hash` 才归类为 `after`。

操作级回滚点用于用户明确选择回滚已部分发布操作；先持久化 `recovery_action = rollback` 和 `rolling_back`，再登记回滚临时路径、校验恢复点并逐文件发布。当前仍为 `before` 的目标无需回滚，等于本操作 `after_hash` 的目标才允许恢复原始字节；原先不存在时只删除本操作创建且哈希匹配的文件。任何第三方修改都会阻止该目标回滚。回滚崩溃后按同一方向继续核验，不能再自动前滚；全部为 `before` 后保留原数据库绑定，在事务内更新实际快照、保存 `rolled_back` 结果及清理计划、删除 pending。回滚也不具备跨文件原子性，失败须显示已恢复和未恢复的目标。

含凭据回滚点按第 22.9 节加密；备份失败时在第一个目标文件发布前终止。操作级回滚点在成功提交后按保留策略清理，首次写入备份和路由接管恢复点不随之删除。提交后清理依赖持久化结果中的清理计划；崩溃或清理失败可重试，禁止先删除索引再删除文件。备份密钥仅在确认没有任何保留备份引用后才能删除。

每个配置写入命令接受 `operation_id` 作为幂等键，并返回结构化状态：`in_progress`、`committed`、`not_published`、`rolled_back`、`recovery_required` 或 `conflict`；后两项保留 pending 供显式恢复。重复提交同一 `operation_id` 返回既有操作状态，不创建第二次写入。按工具、规范化路径排序获取锁；同路径操作串行执行，排队后重新读取配置、哈希和绑定，不能复用排队前构造的补丁。UI 提交预览时的配置版本和快照哈希；不匹配时返回冲突并要求重新加载。

Agent Dock 同目录多进程写入由单实例写锁阻止；不同程序副本访问同一工具文件时仍需第 22.8 节目标锁，不得开放未取得锁的多副本同时写入。目标锁应同时覆盖 Provider、MCP、Prompt 及项目发布，不能各模块各自持有互不相识的锁。对不存在目标的只读计划使用最近真实祖先加缺失目录分量和文件名（I375），实际准备/发布前须由已授权业务准备真实父目录，对现有目标核实实际文件身份；链接、别名路径、大小写和共享挂载未核实的组合拒绝发布。不协作的外部程序不受此锁保护，哈希检查只能缩小竞态窗口，不能构成条件写保证。

### 9.6 路由停止、退出与恢复直连

用户主动停止路由或正常退出时，先停止接受新的切换和路由配置修改，等待正在进行的发布操作到达可恢复边界，再恢复工具直连投影并读回验证，最后才停止 Axum 服务和后台任务。恢复直连失败时默认取消关闭／停止动作、保持路由服务运行并显示重试及恢复入口；不能显示“已停止”或静默关闭服务。用户明确选择强制退出时，必须提示工具配置仍指向本机路由、退出后请求会失败，并保留 pending 与恢复说明；强制退出不得由超时自动触发。进程崩溃或系统强制终止无法执行此流程，下次启动先恢复 pending，再读取 `routing.restore_modes` 并重新确认实际监听状态。

路由“期望恢复模式”“工具文件当前投影”“Axum 实际监听”和“外部工具实际加载状态”是四项不同状态。应用只能确认自身监听及文件读回；除非该工具有可验证的运行时查询能力，否则不得把配置写入或 Axum 已启动显示为目标工具已切换成功。

I105 补充：正常退出恢复直连不得删除用户期望的路由模式。`routing.restore_modes` 中来自活动原生接管的条目附带 `nativeTakeoverOperationId`（原已提交接管操作 UUID，不含凭据正文）；该标记不等于文件仍处于接管状态。其他工具的退出准备、重复关闭和监听启动失败须保留该条目。启动时若原生接管仍完整存在，先按正式契约审查 CLI、路径、文件、令牌及加密恢复点再启动监听；若已恢复直连，则必须通过新的原生投影与提交收据完成重新接管，不能仅恢复数据库模式。重新投影尚未实现时返回 `RecoveryRequired`、保留直连与意图，并显示恢复错误。用户明确成功停止路由时可清除意图；启动失败不具有清除原生意图的授权。

I106 已补充正常直连恢复后冻结计划与原生重新投影的内部实现；只有已提交计划、当前来源和已核实契约同时满足时才执行。历史缺计划、终态计划、来源变化及未核实生产能力仍按上述拒绝边界处理，当前实施与验证见 §20.2 I106。

## 10. 工具运行模式

每个工具的模式为：

```text
Direct       工具直接访问当前 Provider
Routing      工具访问本地路由，由路由选择 Provider
Aggregation  工具模型列表映射多个 Provider
```

### 10.1 直连模式（Direct）

Direct 模式向工具写入 Provider 的真实地址、模型和工具需要的连接字段。API Key 从密钥链读取后，仅按工具原生格式写入工具规定路径；Agent Dock 自有配置、明文备份及导出文件不得保存凭据正文。目标文件与临时文件的权限按第 9.4 节处理。

### 10.2 路由模式（Routing）

Routing 模式向工具写入由工具契约生成的本地地址，并按工具契约投影独立路由 token。默认逻辑归属可表示为：

```text
route_path_strategy = contract_defined
route_base_url = http://127.0.0.1:{routing.listen_port}/agent-dock/{tool_id}
route_suffix = <tool-declared protocol suffix, or empty>
route_header = X-Agent-Dock-Token: <per-tool-route-token>   # header_token
api_key  = <per-tool-route-token>                            # api_key_token
```

上例不是所有工具的最终 URL。工具客户端会自行追加 `/v1`、`/messages` 或 `/responses` 时，契约只能写追加前的 `base_url`；追加规则和是否能携带唯一工具路径必须由目标版本夹具确认。无法唯一归属的工具使用专用监听端口、契约支持的 token/header，或保持只读／不支持。

真实 Provider 地址和模型从数据库读取，真实凭据只从密钥链进入请求内存。`PROXY_MANAGED` 不是认证值，也不能作为所有工具的通用 API Key；只有契约明确支持固定占位且同时使用 `loopback_untrusted` 时才允许出现。`header_token` 必须写入工具支持的 Header 槽位，`api_key_token` 必须将密钥链中的 per-tool token 写入工具原生 API Key 槽位，不能复用 Provider 凭据。进入路由前保存直连 Provider 和接管恢复点；退出路由时基于当前文件恢复直连受管字段、保留外部编辑，必要时使用恢复点与待完成记录重放。应用退出前保存 `routing.restore_modes`，先恢复直连，再停止路由；恢复失败时按第 22.10 节阻止正常退出，不能只登记下次启动恢复就报告已恢复直连。启动时重新检测实际监听状态并按恢复意图接管，不将退出时已发布的直连模式误认为用户关闭了路由。

默认监听地址为 `127.0.0.1`，默认端口为 `15721`，用户可配置 `1024`～`65535` 范围内的端口。端口被占用时直接返回错误，不能自动改端口；端口变更必须作为一次配置发布操作，先启动并验证新监听，再更新工具投影，避免工具指向未知端口。

### 10.3 聚合模式（Aggregation）

目标支持 Claude Code 和 Codex；在对应工具版本、模型目录和协议夹具完成前，Aggregation 仅允许只读发现或返回 `unsupported_version`／`unsupported_format`，不能以别名映射模拟兼容：

- 默认 Provider 使用原始模型 ID；原始模型仅归属当前启用默认成员，默认项缺模型、禁用、核验失效、凭据待恢复或熔断时明确失败，不改投其他成员。
- 其他 Provider 使用 `ad-{provider-slug}-{model-id}` 别名。
- 别名映射保存于 `routing_model_aliases`，关系为 `alias → provider_id → model_id`。
- 新建别名生成时可以追加稳定哈希后缀形成候选；保存时仍检查完整命名空间，冲突返回 `path_conflict`，不修改已保存别名。
- 显式别名固定到其启用聚合成员和真实模型；只有 Aggregation 解析该映射，Routing 不读取聚合别名。
- Aggregation 不使用故障转移队列，也不接受排除已尝试 Provider 的重试选择；失败始终归属于原选成员。
- 默认 Provider 不能直接删除。
- Codex 模型目录变化后按版本兼容矩阵提示重启客户端或守护进程。
- 默认 Provider 变更、原始模型 ID 与别名冲突、成员移除及旧别名有效期使用同一安全发布流程；重复别名或模型 ID 返回 `path_conflict`，不自动重分配既有别名。工具契约未声明模型目录时只显示数据库中的用户绑定，不从上游响应推断持久化别名。

I185在数据库事务内统一校验保存别名、切换默认Provider和编辑默认Provider模型时的命名空间冲突；拒绝时回滚绑定、模型、版本及收据。运行时遇到历史重名同样返回`path_conflict`，不因默认成员的健康状态改变名字含义。完成操作的原ID收据优先重放，不覆盖后续默认选择或重分配别名；凭据pending和原生接管期间的变更按§20.2 I185停止。此为通用选择器边界，未开放工具原生模型目录或未经核实的聚合投影。

I291 别名候选生成合同（2026-10-26，A1/A2/A3，实施责任：Agent Dock开发）：新增主窗口只读命令 `routing_suggest_model_alias`，输入为 Claude Code/Codex 工具 ID、Provider UUID、期望 Provider revision 和模型 ID；仅为启用且核验通过、无凭据 pending 的非默认聚合成员生成候选，不读凭据、不写文件、不发上游请求、不保存操作收据。先复用该工具同一 Provider/模型已保存的字典序首个别名；已保存名与默认原始模型重名则返回 `path_conflict`，不换名。新候选使用 `ad-{provider-slug}-{model-slug}`，slug 将 ASCII 字母数字转小写、其他连续字符折为连字符，Provider/模型各最多 40/90 字符，空值回退为 provider/model；完整命名空间包括全部已保存别名和启用默认成员的原始模型。冲突时按工具 ID、Provider UUID、原始模型 ID 的规范 JSON 计算 SHA-256，依次尝试 12/20/32/64 位后缀，全部占用返回 `path_conflict`。输出含输入归属、候选和 `isExisting`，不预留名称；前端只填入新建草稿，已有映射提示用户编辑。保存沿用既有 revision CAS、默认命名空间、成员资格和原生接管门禁，竞态不自动改名重试。生成不代表原生工具模型目录已支持，外部兼容性门禁不变。

## 11. 本地路由实现

### 11.1 服务结构

```rust
pub struct RoutingService {
    pub server: Arc<ProxyServer>,
    pub provider_router: Arc<ProviderRouter>,
    pub http_client: reqwest::Client,
    pub shutdown: CancellationToken,
}
```

Axum 监听回环地址并在 Tauri 进程内运行。Reqwest 使用共享 Client 和连接池，避免每个请求重新建立连接。

### 11.2 统一请求模型

```rust
pub struct UnifiedRequest {
    pub request_id: RequestId,
    pub tool_id: ToolId,
    pub model: String,
    pub messages: Vec<UnifiedMessage>,
    pub tools: Vec<UnifiedTool>,
    pub thinking: Option<ThinkingConfig>,
    pub stream: bool,
    pub metadata: RequestMetadata,
}

pub enum UnifiedEvent {
    MessageStart,
    ContentDelta { item: StreamItemRef, text: String },
    ThinkingDelta { item: StreamItemRef, text: String },
    ToolCallStart { item: StreamItemRef, call: ToolCall },
    ToolCallDelta { item: StreamItemRef, delta: String },
    ItemEnd(StreamItemRef),
    Usage(UsageSnapshot),
    MessageEnd,
    Error(UpstreamError),
}

pub struct StreamItemRef {
    pub item_id: String,
    pub content_index: u32,
}
```

同一请求内的内容块和工具调用使用稳定关联标识，增量与结束事件必须能定位原块，不能依赖“最近一次工具调用”推断交错事件。图片只能作为 `UnifiedMessage.content` 中的 `ContentBlock::Image` 出现，禁止再维护独立图片列表；这样可以保持图片在原始消息中的位置。字段和协议映射按已加载工具契约确认，未覆盖参数按能力矩阵拒绝或执行已获允许的降级。

### 11.3 协议适配器

I388 实施结果（2026-11-11）：新增5项含4组实际TCP共78次入站/78次上游，两个入站JSON/SSE的缓存、候选+推理客户端投影、原生独立计量、终帧缺失不继承、零/缺值、模型/长度/安全拒绝及坏尾/取消/超时/未EOF停服通过。最终相关回归152通过/0失败/1忽略，执行67.70秒，生产Rust检查通过。首轮148通过/4失败/1忽略保留，修正共享JSON兼容与测试夹具但不放宽原生/专用边界；真实账号/CLI/密钥链/跨平台和全部77项整项状态保持。见[Gemini上游独立计量](验证/2026-11-11-Gemini上游独立计量.txt)。

I388 Gemini上游独立计量合同（2026-11-11，P4/R2/R7/R8/U2/U4，编码前登记）：修正既有Chat/Responses入站→Gemini上游JSON/SSE计量，不重写原生Gemini和Messages专用路径。原生observe_json/GeminiObserver先校验身份、单候选、内容、终态及计数；内部普通输入=prompt-cache（两者已知），输出沿I367/I368原生合同记录候选数，缓存创建及费用保持未知，不以客户端投影改变原生账目。客户端prompt投影原生prompt，completion仅在candidatesTokenCount及thoughtsTokenCount均已知时checked_add，reasoning细分为thoughts；缓存读保留、缓存写未知，无usage不发空帧。total仅在toolUsePromptTokenCount显式0时投影原生total；工具提示非零/缺失不擅自归入Chat输入/输出。已知计数限SQLite整数，组成总数沿原生规则校验，未知不补零。JSON和SSE的STOP/MAX_TOKENS保留stop/tool_calls/length；原生明确安全拒绝转换为upstream_rejected，不输出成功DONE。SSE按已校验完整原生帧实时转换，原生观察器保留终帧资格，只有真实EOF及原生/适配/客户端三层通过才确认计量并发布成功终态；终帧有效事件刷新空闲期限，心跳不刷新。中间/终帧累计快照不求和，终帧缺失不继承中间用量；EOF前取消/超时/停服全部用量未知，坏身份/坏尾/非法计数清空用量且不重试已响应上游。原生字段依据沿I365/I367/I368保存的Google UsageMetadata/discovery，固定验收包括缓存、显式零/缺失、推理/工具提示、终帧覆盖、实际模型、未知费用、长度/安全拒绝、非法计量/身份/坏尾、超时/取消/停服、SQLite单次尝试与实际流释放。仅修复已授权路径；原生思考签名无损、全部内容无损转换、正式Provider/SDK/CLI/密钥链/跨平台和其他待决不由本增量授予资格。

I387 实施结果（2026-11-11）：5项新增测试含4组实际TCP共41次入站/41次上游，缓存/推理/实际模型、42纳美元、零/缺值、额外计费、长度/过滤、非法身份/计量/坏尾及取消/超时/终态后未EOF停服与SQLite单次归属通过。最终相关回归131通过/0失败/1忽略（63.70秒），生产Rust检查通过；真实Provider/SDK/CLI、系统密钥链/秘密场景及macOS/Linux联合未验证，全部77项整项状态保持。首轮130通过/1失败/1忽略保留；旧SSE夹具补合法object并保留I182既有content_filter支持，原生/Gemini终态边界不变。见[Responses上游独立计量](验证/2026-11-11-Responses上游独立计量.txt)。

I387 Responses上游独立计量合同（2026-11-11，P4/R2/R7/R8/U2/U4，编码前登记）：仅修复已有Chat入站到Responses上游的JSON/SSE路径，复用ResponsesUsageObserver校验原生身份、终态、序号、用量整数/分类和定价资格，内部账目直接使用原生ResponseMeasurement。客户端prompt为原生总input，completion为总output，total仅投影原生已知值；cached和reasoning分别投影到Chat对应details，reasoning是输出子集不另加输出，缺分类不得补零；无usage不新增空用量帧。内部普通输入为总输入减缓存读（两者齐备），独立缓存写按既有Responses合同为0；service_tier或额外非空计费字段保持费用不支持，不能被转换抹去。completed正常结束；无error的incomplete/max_output_tokens或content_filter分别映射length/content_filter，其他失败稳定拒绝。该豁免仅在Chat转换入口使用，原生入口及Gemini专用长度边界保持。SSE先完整原生组帧再转换，成功终标记等待真实HTTP EOF和三层校验；EOF前取消/超时/停服保留已知输入，最终输出未知，坏尾/非法格式清空用量，不重试已响应上游。验收包括JSON/SSE、缓存/推理/实际模型/费用、缺失与零、额外计费、长度/失败、非法身份/序号/用量/坏尾、心跳超时/断开/终态后未EOF停服及SQLite单次尝试归属。旧无object等畸形夹具须修为合法原生样例，不放宽生产。沿I361/I364/I369/I371已登记的Responses计量和终态字段，不新增真实Provider/CLI/凭据/跨平台资格；Messages入站跨协议流式及签名无损待决保持。实施结果另记。

I386 Messages上游跨协议计量合同（2026-11-10，P4/R2/R7/R8/U2/U4，编码前登记）：现有Chat/Responses入站到Messages上游的JSON/SSE不能把Messages的普通input_tokens直接重命名为总prompt。复用MessagesObserver先核对原生身份、生命周期、整数、累计更正和TTL等定价限制，内部账目直接取原生ResponseMeasurement，不从转换后的Chat用量反算。客户端Chat总prompt仅在普通输入、缓存读、缓存写全部已知时求和，details沿既有cached_tokens/cache_write_tokens字段；缺类别不补零，输出和总数独立按已知类别投影；Responses沿原有编码器投影，不新增外部字段。原生message_start输出下界不作为最终输出，SSE只有真实EOF和原生/转换/客户端观察器全部通过才发布成功终态；坏尾/非法计量不发布成功且不重试已响应上游，格式失败清空用量，取消/超时保留已知输入类别而最终输出未知。原生JSON和SSE门禁会拒绝旧转换器曾宽松接受的无身份/无块生命周期畸形上游，这类夹具须改为有效原生样例而非放宽生产校验。验收覆盖两种入站×JSON/SSE、普通12/读2/写3/输出4、累计更正、缺类别/最终输出、TTL/额外计费、溢出/倒退/坏尾、取消/超时/停服、SQLite模型/分类/费用及单次上游归属。仅修正既有已授权路径，不解除D04真实账号/CLI/秘密投影与跨平台资格；签名无损及Messages入站跨协议流式初始计量待决保持。

I386 实施结果（2026-11-10）：新增五项测试（四组实际TCP共40次入站/40次上游及一项纯逻辑），覆盖两个入站×JSON/SSE的分类/费用、累计更正、缺值、零/溢出、TTL/额外计费、非法身份/坏尾、超时/断开/未EOF停服。最终相关回归126通过/0失败/1忽略，生产检查通过，1项真实Codex CLI/系统密钥链测试未运行；首轮全空usage帧回归已修正，后续旧缓存未知断言按显式零夹具精确更正，两轮失败保留。真实Provider/SDK/CLI、秘密场景、跨平台及完整协议组合未完成或未验证，全部77项整项状态保持。见[Messages上游独立计量](验证/2026-11-10-Messages上游独立计量.txt)。

I373 Chat SSE 填充字段合同（2026-11-09，P4/R2/R7/R8，已交付并完成本机子范围验证）：官方 Chat streaming-events 索引声明顶层 obfuscation 为可选字符串，默认可能出现，仅用于流块大小填充。原生 Chat SSE 在既有单事件1MiB预算内校验类型并保留该字段；Gemini 转换在同一原生校验后接受并丢弃填充，不进入文本、工具参数、用量或日志；Responses 转换沿既有已校验帧路径，不投影为业务字段。缺失或 null 沿可选字段处理，非字符串返回 parse_failed，普通 JSON 中非 null 填充字段返回 unsupported_format；不接受独立填充事件、不放宽身份、生命周期、终态或未知业务字段规则。验收包含 UTF-8 分片、文本/工具/用量帧、空值/错误类型、预算、实际 TCP 和 SQLite 计量/归属；直接官方页面403不计成功读取，依据为 OpenAI Docs 官方索引摘录，真实账号/CLI/跨平台资格不变。

I373 Messages 跨协议流式待决补充：Chat 的 include_usage 只在流末提供最终用量，Messages 起始 Message 的必填输入/输出计数不能由此前内容可靠推导。尚无可同时保持实时输出、原生必填合同和未知用量不补零的映射决议；继续发送前 unsupported_format，不使用整响应缓冲后的 SSE 冒充实时流式，也不扩大原生 Messages 缺失字段的可写兼容范围。该问题登记于 D04，其他通用模块继续开发。

I372 Gemini→Messages SSE 实施合同（2026-11-09，P4/R2/R7/R8，已交付并完成本机子范围验证）：在 I368 精确 streamGenerateContent/alt=sse、I369 Messages 请求转换及既有 Provider/网络/凭据资格内发送 stream=true；maxOutputTokens 必须显式给出，保留 Messages 原生请求校验。复用 MessagesObserver 组帧、生命周期、累计用量和工具参数校验，转换专用读取包含 message_stop；原生转发仍将 message_stop 留待 EOF。文本起始值及 text_delta 即时输出，文本块顺序处理，工具调用可并行交错参数，调用后文本拒绝；完整函数对象和成功终态在真实 EOF 后发布。end_turn/tool_use→STOP、max_tokens→MAX_TOKENS，其他停止语义、thinking/签名/引用/未知非空字段失败关闭，已响应上游不重试。事件1MiB、累计文本/参数/标识10MiB、内容块/非空delta各1024，最终重建JSON各10MiB且终帧1MiB；有效事件含终态刷新空闲期限，ping/注释不刷新。EOF前全部用量未知；EOF后沿原生独立普通输入/缓存读写/最终输出，不使用起始输出下界补全最终缺值，费用及TTL资格保持原观察器。验收须含分片UTF-8/多行、文本/并行参数/长度、预算/未知语义、实际TCP/SQLite及取消/超时/停服。外部依据复用 I362 已校验的官方 TypeScript SDK 固定提交50572e0dd036a85347dc870010ad313490df6830与 I368/I369 Google 摘录；本轮官方网页虽200但为 App unavailable in region，不计成功读取。正式CLI、多方法契约、凭据投影、签名无损转换及真实账号/跨平台联合仍按D04门禁独立验收。

I371 Gemini→Responses SSE 合同（2026-10-30，P4/R2/R7/R8，已交付并完成本机子范围验证）：沿 I368 精确 streamGenerateContent/alt=sse、I369 无状态请求和既有资格门禁开放 Responses 上游，发送 stream=true、store=false，不发送 Chat stream_options。直接消费 ResponsesUsageObserver 校验帧，额外要求递增 sequence_number、稳定 item ID/连续 output_index、message content_index 生命周期和 delta→text.done→part.done→item.done→最终 output 快照一致；函数参数支持多个调用交错，arguments.done 与 item.done/最终快照逐字核对，完整对象与成功终态等待真实 EOF。文本按完整事件实时发送，文本项和块严格按序，不支持交错文本项或调用后文本；未知非空字段、引用/logprobs、refusal/reasoning、坏参数、截断、坏尾和未登记事件失败关闭，不重试已响应上游。仅无 error 的 incomplete/max_output_tokens 映射 MAX_TOKENS，其他失败仍 upstream_rejected；此豁免只用于新转换入口，不改变原生观察器合同。单事件1MiB、累计文本/参数/标识10MiB、输出项/内容块/非空增量总数各最多1024，最终原生与Gemini JSON另按含结构开销10MiB校验，最终输出事件仍限1MiB。有效事件刷新空闲期限，心跳不刷新；取消/停服复用 Runtime。原生独立计量在成功 EOF 校验前未知，缺值不补零，非零推理拒绝，未知推理细分不投影候选计数。验收包含请求/单字节UTF-8/多行/并行调用/长度/预算/快照冲突和实际TCP/SQLite生命周期。字段依据见[Responses SSE摘录](验证/2026-10-30-Gemini到Responses-SSE字段依据.json)，直接官方页面403如实留存，检索混入的Realtime/WebSocket字段不用于本合同。Messages跨协议流式、正式CLI及多方法契约门禁保持。

I370 Gemini→Chat Completions SSE 合同（2026-10-30，P4/R2/R7/R8，编码前登记）：在 I368 精确 streamGenerateContent/alt=sse 和既有资格门禁内，仅为 Chat 上游开放 I369 请求子范围，发送 stream=true 及 stream_options.include_usage=true。Messages/Responses 流式仍在上游前返回 unsupported_format；现有通用转换会过滤签名、引用或快照语义，不能据其 Chat 中间输出授予兼容资格。文本逐帧实时发送，不整响应延迟冒充流式；函数参数有界收集；累计文本/参数等内容限10MiB，非空文本事件数与调用数合计最多1024，重建原生JSON和最终Gemini JSON均另按含结构开销的10MiB检查。唯一完整 ID/name、并行 index 稳定，完整对象在 EOF 后一次编码，文本出现在调用后、未知 delta/非空推理或引用、坏参数及不支持终态失败。Chat 单事件及转换事件限1MiB，复用原生 Chat 观察器校验身份、DONE、用量与坏尾；转换入口保留重复 usage 帧以核对原始细分，不让转发去重隐藏语义变化。成功 finishReason 等待真实 EOF，截断/错误/超时/取消/停服不发布成功终帧、不重试已响应上游。有效 role/参数/终止/用量事件均刷新空闲期限，心跳不刷新；内部错误沿 I368 脱敏格式。计量来自原生观察器，EOF 前用量保持未知，未知推理细分不虚构 candidatesTokenCount，计量映射沿 I369。验收含分片/多行/UTF-8、并行参数与重复调用、预算、长度/未知计量、坏尾、实际 TCP 生命周期和 SQLite 归属；正式 CLI、多方法契约及其他上游流式仍待决，不扩展 D04 整体资格。

I369 Gemini 入站跨协议 JSON 合同（2026-10-30，P4/R2/R7/R8，编码前登记）：在 I367 的精确 generateContent 入口、契约和生产资格门禁内，开放到 Chat Completions、Responses、Messages 的普通 JSON 子范围；streamGenerateContent 跨协议仍在发送前拒绝。请求以 Chat 消息作既有适配器的中间格式，不新增网络、凭据或重试链。支持 system 文本、交替 user/model 轮次、用户 inlineData 图片、显式唯一 ID 的函数调用及匹配 name/ID 的完整并行函数结果；结果对象以 JSON 文本传递。模型轮次中文本只能在函数调用前，结果只能在用户文本/图片前，禁止未答复调用、孤立/重复/错误关联及末尾 model prefill。没有 ID 的历史、thought/thoughtSignature、安全设置、topK、stopSequences、结构化输出及 thinkingConfig 等无法等价转换选项稳定拒绝，不擅自生成关联 ID 或默认 Token 上限。

工具支持 parametersJsonSchema 原样投影，及 Google parameters 的明确基本子范围（type/description/enum/properties/required/items，递归限32层，类型小写映射；其他关键字拒绝），目标函数 strict=false；名称限定公共64字符范围并唯一。toolConfig 支持 AUTO/ANY/NONE，allowedFunctionNames 仅 ANY 且恰好一个已声明函数可映射指定调用，多函数允许列表及 VALIDATED 拒绝。Responses 强制 store=false；Messages 要求显式 maxOutputTokens，temperature 不得超过1，NONE 通过原生 none 表达，并在适配后合并相邻用户工具结果/文本块再执行原生请求校验，保持并行结果同一轮次。请求/响应各限10MiB、转换内容最多1024块。

响应由三个上游的原生观察器独立校验身份、终态和计量，直接按原顺序编码 Gemini 文本/functionCall，不经 Chat 重建用量。Chat 单 choice，stop/tool_calls→STOP、length→MAX_TOKENS；Responses completed→STOP，incomplete/max_output_tokens→MAX_TOKENS；Messages end_turn/tool_use→STOP、max_tokens→MAX_TOKENS。拒绝 refusal、thinking/签名、annotations/citations、未知内容、坏工具参数/身份、文本落在调用后及 stop_sequence；过滤/失败终态返回脱敏稳定错误而不伪造 STOP。响应模型与ID来自上游，不生成虚假的上游身份。已收到响应后转换失败不重试。Gemini 输出的未知计数省略；Chat/Responses 总输入直接投影原生总数，Messages 仅在普通输入和缓存读写全部已知时求和，不能把普通输入冒充总输入；非零推理或额外输出类别拒绝，推理细分缺失时不把总输出冒充 candidatesTokenCount。日志仍使用原生完整计量和实际模型；Responses length 原生观察器的 upstream_rejected 仅在明确 max_output_tokens 且完整身份/用量校验通过时可转换成功。取消/超时/停服、SQLite归属、网络与凭据许可沿 Runtime。验收包括三个实际 TCP 上游、并行关联、未知用量、长度终态、零上游拒绝、错误脱敏及不重试；真实 Provider/SDK/CLI 与跨平台资格不因回环通过自动开放。

I368 Gemini Native 原生 SSE 入站合同（2026-10-30，P4/R2/R7/R8，编码前登记）：扩展 I367 的精确路径至 `:streamGenerateContent`，流式契约后缀必须为 `/v1beta/models/{model}:streamGenerateContent`；只接受唯一原样查询 `alt=sse`，拒绝缺失、重复、编码别名、key 或其他查询，不将客户端查询投影上游。stream 由路径决定，请求体仍拒绝 stream 字段，沿用 I367 请求及同协议、凭据、网络和正式工具资格门禁。依据为 Google 当日 discovery 与 python-genai v1.47.0 的 models.py/_api_client.py；方法与 SDK 摘录随交付留证，不声称真实账号或 SDK 联合验证。

逐帧增量解析 UTF-8 SSE，支持 CR/LF/CRLF、分片和多行 data，单帧含未知字段/注释限1MiB，非数据心跳不刷新有效事件超时。JSON/data 行内容保留，SSE 换行规范化为 LF；仅接受无 event 或 message 的数据事件，未知 event、[DONE]、上游 error、双候选、坏内容和计数返回稳定错误。中间 candidate 可无 finishReason 或显式空字符串（官方说明为空表示未停止）；终帧可只有 finishReason 而无 content，终态沿 I367，缺终态/坏尾/终态后数据失败。终态帧暂存至 EOF 校验完成，其他帧实时有界发送；终态首次观察刷新一次有效事件期限，随后心跳不续期。不附加 Chat [DONE]，不整流缓存或重建内容。modelVersion/responseId 若出现必须前后一致。

计量只在 EOF 校验成功后采最终终态帧显式 usageMetadata，既不相加中间累计值，也不沿用中间值冒充完整请求用量；缺类别保持未知，沿 I367 独立计量与费用未知规则。等待 EOF 时取消/超时，即使曾观察终帧也保留未知用量。安全拦截原生终态保留但日志记 upstream_rejected，失败后不重试；超时/取消/停服仍未知。异常使用 Agent Dock 内部 data:{error,request_id}，脱敏且不发送成功终帧，不声称 google.rpc.Status 兼容。验收含分片/多行/UTF-8/预算/签名、空终帧、重复身份、坏尾与错误、缺用量、取消及心跳、SQLite 计量和不重试。终态后单独 usage、工具参数增量等未定义格式保持拒绝；真实 Gemini CLI 与跨协议门禁保持。当前 ToolContract 每工具仅单一后缀，I368 仅在显式 stream 后缀契约下开放，不隐式由 JSON 后缀授予配对入口；正式工具同时使用两种方法的契约扩展和联合验证继续列入 D04。

I367 Gemini Native 原生 JSON 入站合同（2026-10-30，P4/R2/R7/R8，编码前登记）：精确注册 `/agent-dock/{tool}/v1beta/models/{model}:generateContent`，契约后缀必须为 `/v1beta/models/{model}:generateContent`。模型段仅允许 ASCII 字母、数字、点、下划线、连字符且不超过200字节，不允许路径、编码转义、查询参数或请求体覆盖路径模型；可选 body.model 仅允许与路径相同的 `models/{model}`，发送上游时移除 body.model，由已选 Provider 的合法模型构造路径。仅 POST/application/json/10MiB，有界读取、网络许可、认证、故障归属、超时、取消和日志沿用 Runtime；只向 Gemini Native Provider 转发，跨协议、streamGenerateContent 与 continuation/store/cachedContent 等未定义字段在发出上游前返回稳定错误。正式 Gemini CLI 契约不授予路由资格。

输入白名单 contents/systemInstruction/tools/toolConfig/generationConfig/safetySettings/model；Content 的 role 可省略或空，非空仅 user/model，systemInstruction 也不使用 system 角色且仅允许文本；Part 支持 text、image inlineData、functionCall、functionResponse 以及 thought/thoughtSignature，不重排内容。函数工具限 functionDeclarations，函数名采用声明与调用描述的共同子范围（ASCII 字母数字、下划线、连字符，1～128字节），点/冒号暂不开放；工具配置限 functionCallingConfig，allowedFunctionNames 仅允许 ANY/VALIDATED 模式。生成配置仅支持单候选、输出上限、temperature/topP/topK、stopSequences（最多5个）、responseMimeType/responseSchema/responseJsonSchema 和 thinkingConfig，逐项校验类型与边界，不补默认值；未知字段、双义内容及非图片 inlineData 拒绝。Google discovery 摘录是字段依据，不是全部模型能力证明。

结构化输出边界：当日 discovery 将 responseSchema 标为弃用，responseJsonSchema 的说明存在内部字段/自引用歧义，_responseJsonSchema 的详细说明也已弃用。仅原样传递明确提交的 responseSchema 或 responseJsonSchema 对象（二者互斥，必须显式 application/json），不校验/改写内部 schema，不承诺全部 schema 特性或目标模型支持；_responseJsonSchema、responseFormat/response_format 等未登记输入返回 unsupported_format。新的字段别名与 SDK/模型兼容范围继续列入 D04，不据摘录推断或自动迁移。

原生 JSON 响应完整读取与终态/整数校验后发布上游原始字节，保留签名、工具、图片和附加元数据；无候选仅在明确 promptFeedback.blockReason 时成立。单候选必须有已登记 finishReason，STOP/MAX_TOKENS 记成功，其他已定义安全/失败终态保留200原生正文但记失败；未结束、畸形或未定义终态返回 parse_failed/unsupported_format，已响应后不重试。沿用 Agent Dock 内部 error.code/message/request_id 错误合同，尚不声明 google.rpc.Status 或 SDK 联合兼容。promptTokenCount 含缓存，普通输入仅在显式缓存读可减时计算；缓存创建未知，缺用量不补零，thoughts/tool-use/附加计费类别保留正文并标记 unsupported_pricing，费用保持未知。显式总数在构成类别齐备时核对 prompt+candidate+thoughts+tool-use。

验收样例包括请求/响应签名与函数调用保留、请求模型独立于实际 Provider 模型、缺缓存与缺 usage 的 NULL、prompt12/cache2/output4 得普通输入10、非零思考与原生拦截保留、坏终态/类型/溢出/计量矛盾拒绝、未知输入/跨协议/查询零上游、HTTP取消/超时/停服/截断及SQLite归属和脱敏。真实账号/SDK/CLI、生产密钥链与跨平台待验证；原生 SSE 和跨协议方向未完成，不扩大D04整体资格。

I366 Gemini 请求参数映射与安全拒绝（2026-10-30，P4/R2，编码前登记）：修正 Chat→Gemini 通用编码器把 top_p 同名发送的问题，显式输出 generationConfig.topP；temperature 保持原生字段。采样参数必须是有限数，top_p 在 [0,1]、temperature 在 [0,2]，不接受 null、字符串、布尔或越界。仅接收既有已声明顶层输入 model/messages、两种输出上限、stream/stream_options、temperature/top_p、stop/stop_sequences、tools/tool_choice；未知顶层字段及原生 topP/generationConfig 混入 Chat 输入均返回 UnsupportedFormat，避免默默忽略参数或同名冲突。输出上限仍遵守既有冲突规则；本条不开放其他参数或改变 HTTP、凭据及正式工具资格。验收包括无参数不注入默认值、0/1/2 边界、JSON/SSE 实际上游正文、未知/非法参数零上游调用、Messages/Responses 原有 Gemini top_p 拒绝回归。

外部依据为当日实际读取的 Google v1beta discovery GenerationConfig（摘录见交付证据）。该 schema 同时注明 Gemini 3.6 Flash 及更新模型可能忽略 topP/temperature；字段名正确不代表每个模型实际支持参数，不据此扩大 Messages/Responses 的 top_p 合同或授予任何真实模型资格。模型级采样能力与默认值仍须按 D04 精确核实；不推断未列举模型。Messages 跨协议 SSE 的起始计量仍待决：固定 Anthropic SDK 的 Message.usage 要求数值 input_tokens/output_tokens，而现有 Chat 流通常仅尾帧提供用量；不能填零、传 null 或缓冲整段后重放来冒充已定义的实时兼容。该问题不阻止修复其他已确定模块。

I365 Messages → Gemini Native JSON 合同（2026-10-30，P4/R2/R7/R8）：在 I363/I364 非流式桥接上扩展 Gemini 目标；I363/I364 的 Gemini 拒绝描述由本条限定子范围替代，其他拒绝保持。输入先通过原生 Messages 校验，经既有 Gemini adapter 投影 system、文本、用户 base64 图片、函数工具历史/文本结果、tool_choice、temperature 与 maxOutputTokens；top_p 尚无本路径确认的等价支持，明确拒绝，不继承旧编码器的同名转发；disable_parallel_tool_use=true 无等价字段，凭据/网络准备前拒绝。请求仅 generateContent，不开放流式。响应仅单 candidate、model 角色、文本/函数调用；对思考、签名、额外内容字段、双义 part 及未知用量类别明确拒绝，不因中间格式未携带这些字段而静默丢弃。文本/工具/length 映射 end_turn/tool_use/max_tokens。

Google v1beta discovery UsageMetadata 已读取并保存来源摘录：promptTokenCount 包含缓存，totalTokenCount 还包含 tool-use prompt/thoughts。Gemini 独立 measurement 保留 Chat 观察器校验所得输出和模型，普通输入仅在显式 cachedContentTokenCount 为非负且不大于 prompt 总数时计算为两者之差；缺失/非法缓存、非零 thoughts 或未映射类别在成功发布前拒绝。cache_write 保持未知，Messages 不补写 cache_creation_input_tokens，SQLite 保留 NULL，费用保持未知；不得借用 Chat 的 cache_write=0 或把总 prompt 直接当普通输入。验收样例 prompt=12/cache=2/output=4 得普通输入10、缓存读2、缓存写未知；cache=0 得普通输入12；缓存缺失/13/负数、thoughtSignature 或 thoughts=1 失败。Runtime 用同一独立 measurement 发布和记账，不从重建 Messages 反算费用。原始函数调用后出现文本、双义 part 或非零/非法候选索引时拒绝，避免 Chat 中间格式重排内容或隐去身份；非字符串 modelVersion/responseId 不回退为请求字段。沿用既有资格、凭据、超时、取消、停服和不重试门禁；本机合成回环不授予真实 Gemini Provider/SDK/CLI 资格。结果见验收记录 I365。


I363 Messages → Chat JSON 合同（2026-10-28，P4/R2/R7/R8，编码前登记）：在 I362 原生路径旁增加非流式 OpenAI Chat Completions 子范围，复用既有 Chat 字段合同、观察器及全部 Runtime 门禁；不授予正式工具/Provider 资格。先执行原生 Messages 输入校验，再转换 system/消息文本、用户 base64 图片、custom 工具定义（Chat strict=false）、对象参数历史及文本工具结果、tool_choice/disable_parallel_tool_use、temperature/top_p、max_tokens→max_completion_tokens。历史必须交替角色且以 user 结束，不能把 assistant prefill 当普通历史；工具结果先于该轮用户正文，assistant 工具后的文本、图片工具结果、is_error=true、thinking（含 disabled）、签名历史、top_k、非空 stop_sequences 均在网络/凭据准备前返回 unsupported_format。stream=true 及 Gemini 目标继续拒绝；Responses JSON 扩展见 I364；不以临时零用量或整段缓冲重放声称实时流支持。

输出只接受完整校验的单 choice Chat JSON；文本及对象参数函数调用转 Messages 内容块，stop/length/tool_calls 分别映射 end_turn/max_tokens/tool_use，length 不被工具覆盖；stop_sequence 固定 null，不猜匹配字符串。拒绝 reasoning/refusal/audio/注解等非空未映射字段、非法/重复工具身份、非对象参数、未知停止原因及无匹配调用的 tool_calls 终态。普通输入和输出必须来自 ChatUsageObserver 的已知计数；缓存缺失导致普通输入未知时返回 unsupported_format，不能把总输入改名为普通输入或补零。已知缓存读写按原测量输出，日志仍采用原上游测量，不从重建 Messages 二次计费。JSON/输出累计限 10 MiB，内容最多 1024 块；编码后由 MessagesObserver 再验格式，EOF 前不发布成功或正文。上游错误/缺失用量/畸形/截断/超限/超时/取消/停服沿原脱敏与不重试边界。验收必须包含请求投影、成功与拒绝、零上游门禁、SQLite 模型/计量归属及生命周期。官方网页本轮直连 403 不计文档验证；沿用既有已确认 Chat 合同及 I362 固定 Anthropic SDK，真实 SDK/账号/CLI 联合仍未验证。

I364 Messages → OpenAI Responses JSON 合同（2026-10-30，P4/R2/R7/R8，编码前登记）：在 I363 的原生 Messages 校验和 Chat 中间格式之上，增加非流式 Responses Provider 子范围；请求经既有 `adapters::encode_request` 投影并强制 `store=false`，保留 system/文本、用户 base64 图片、工具历史、工具选择、并行调用和输出上限。Responses 流式、Gemini 目标及签名 thinking/stop_sequence 仍拒绝，不把有状态选项或未知字段静默改写。响应先由既有 Responses 解码器转为 Chat，再由 ChatUsageObserver 校验单 choice、终态和用量，补回 Responses `input_tokens_details.cached_tokens` 与 `output_tokens_details.reasoning_tokens` 的已声明细分；只有缓存和输出均已知时才生成 Messages JSON。工具调用、length 和文本分别映射 tool_use、max_tokens 和 end_turn；输出未知缓存、推理 token、拒绝内容、错误、截断、超限、取消和停服均在成功正文发布前失败。真实回环 HTTP 覆盖请求模型、`store=false`、工具/缓存计量、失败脱敏和生命周期；不解除真实账号、SDK、CLI 或生产工具资格。

```rust
pub trait ProtocolAdapter {
    fn protocol(&self) -> Protocol;
    fn decode_request(&self, request: HttpRequest)
                      -> Result<UnifiedRequest, ProtocolError>;
    fn encode_request(&self, request: &UnifiedRequest)
                      -> Result<HttpRequest, ProtocolError>;
    fn decode_response(&self, response: HttpResponse)
                       -> Result<UnifiedResponse, ProtocolError>;
    fn encode_response(&self, response: &UnifiedResponse)
                       -> Result<HttpResponse, ProtocolError>;
    fn decode_stream_event(&self, state: &mut ProtocolStreamState, event: &[u8])
                           -> Result<Vec<UnifiedEvent>, ProtocolError>;
    fn encode_stream_event(&self, state: &mut ProtocolStreamState, event: &UnifiedEvent)
                           -> Result<Vec<u8>, ProtocolError>;
}
```

非流式响应先解码为统一响应，再由客户端协议适配器编码。流式解码与编码上下文按请求、方向独立创建，用于事件关联、片段拼接、结束与用量累计，不能放入共享静态适配器污染其他请求；`ProtocolStreamState` 按第 22.11 节实现，协议终态必须在适配器测试夹具中逐一验证。

I80允许Responses同协议使用保留字段的路径：先执行请求边界和路由模型校验，响应经独立观察器验证身份、用量、声明事件和终态后发布，避免统一文本模型重建时丢失原生字段。此路径不承担跨协议转换，不支持的有状态请求或未声明流事件明确拒绝；边界见第20.2节I80。跨协议仍按上述统一模型转换。

I182扩展既有Chat入站→Responses上游子范围：EasyInputMessage文本/用户图片、正文与工具调用分离、JSON Schema格式及JSON/SSE拒绝与incomplete原因映射；正式消息生命周期不因message added误拒绝。具体输入/输出/拒绝范围见§20.2 I182，固定样例位于tests/fixtures/protocols/openai_responses/1/chat-conversion。该路径继续使用Chat用量观察器，缺失缓存保持未知，不改变I80对原生Responses终态的统计规则。

I362 Messages 原生入站合同（2026-10-28，P4/R2/R7/R8，编码前登记，实施责任：Agent Dock 开发）：复用现有 RoutingRuntime 的归属、鉴权、网络/凭据门禁、重试、超时、取消及日志链，增加契约精确 suffix `/v1/messages`。只接 Anthropic Messages 上游；其他协议在网络与凭据准备前返回 `unsupported_format`。正式 Claude/Codex 工具资格不改变。依据为 Anthropic 官方 TypeScript SDK 的固定提交 `50572e0dd036a85347dc870010ad313490df6830` 中 messages.ts 及官方文档索引；网页虽 HTTP 200 实为区域限制页，不作为已读取文档证据。

输入为 POST application/json，原有 10 MiB 上限；仅固定版本 `2023-06-01`（可缺省），拒绝查询参数、beta Header、未知字段、服务端工具、文档/URL 图片、cache_control 及未经核实选项。支持 model、max_tokens、stream、system 文本、user/assistant 文本和用户 base64 图片、自定义工具及选择、对象参数调用/紧随调用的工具结果、签名 thinking/redacted_thinking 历史、enabled/disabled thinking 及等价采样参数；字段类型、角色、调用身份/结果关联和预算必须校验，原生正文除路由模型外不重建。无效输入 `invalid_input`，未声明语义 `unsupported_format`，均不得发上游。入口鉴权、版本、方法及正文失败均输出带 request_id 的 Messages error 对象；已响应后的流式错误同样使用 Messages error 事件，不回显上游正文。

普通响应完整读取、校验身份/内容块/停止原因/用量后返回原始字节。流式逐完整 SSE 事件校验并保留原生字段，包括 opaque signature、stop_sequence 与缓存细分；message_start → 已登记索引的块增量/结束 → message_delta → message_stop，拒绝重复/孤立/未闭合块、不完整 JSON 工具参数、未知事件、结束后数据、损坏/错误/截断。最终 message_stop 仅在上游 EOF、组帧和状态校验均成功后发布，无 `[DONE]`；错误输出脱敏的 Anthropic error 事件，不复制上游错误正文、不对已响应请求重试。SSE 单帧 1 MiB、累计内容/工具参数 10 MiB、块最多 1024；心跳不续有意义事件空闲时限。取消/停止复用现有回压和任务释放流程。

计量直接使用 Anthropic input_tokens（普通输入，不扣缓存）、output_tokens、cache_read_input_tokens、cache_creation_input_tokens；缺值/显式 null 保持未知。message_delta 非空计数按累计值更新，不能下降；不是相加。尚未完整结束或最终停止 message_delta 缺少非空 output_tokens 时，起始帧的输出计数只是下界，对外 measurement 的 output_tokens 保持未知，避免中断请求误计完整费用。整数溢出、负数/错类型、TTL 总量不符拒绝。TTL、服务端工具、非标准服务等级及未知计费字段保留正文但标记 unsupported_pricing，不以单一 cache-write 价格猜测复合类别。验收样例覆盖文本/图片/函数/签名、JSON/SSE、缓存与累计更正、缺失用量、拒绝零上游、坏尾帧/超限/截断/错误、超时/取消/停服及 SQLite 归属；本机合成上游不代表真实账号或原生工具验收。Chat/Gemini/Responses → Messages 的流式初始用量、签名思考及 stop_sequence 等无损规则仍待定义，不通过临时零值或普通文本冒充兼容。

I361 Responses 入站跨协议合同（2026-10-28，P4/R2/R7/R8，编码前登记）：保留 I80 同协议原文路径；其他上游先将显式 `store=false` 的无状态 Responses 请求规范化为既有 Chat 中间格式，再复用各上游适配器。支持 instructions、消息文本/用户 URL 或 data URL 图片、带稳定 call_id 的函数调用/字符串结果、显式 strict 的函数定义、工具选择、温度/top_p、输出上限及等价结构化格式；不因参数名相似而丢弃含义。未知字段、服务端会话/后台/存储、文件 ID、内建工具、加密推理/未经核实的思考文本表示稳定拒绝；目标协议不能保持 strict、并行调用或 reasoning 等选项时发送前拒绝。

普通响应和有界 SSE 都将单一 Chat choice 的文本、拒绝和交错函数参数编码为 Responses message/function_call 项，维护稳定响应/item/call 身份、输出索引及递增 sequence_number；length/content_filter 对应 incomplete 原因。成功终态只在上游 EOF、原观察器与转换器均完整校验后发布，不发送 Chat 的 [DONE]，失败只发脱敏 error 事件且不重试。聚合缓存有总预算，未知语义和异常参数片段不伪造完成。计量继续使用上游的既有观察器，不从客户端重建结果二次计费，缺失用量/缓存不补零。网络、凭据、Provider 核验资格、重试与停服门禁不扩大。

I361 的明确边界：JSON 与累计转换输入限 10 MiB、SSE 单事件限 1 MiB、输出项最多 1024 个；最终快照超过事件上限时返回失败，不提前发布 completed。Chat 图片保留 auto/low/high；Anthropic/Gemini 只接受 data URL 及缺失或 auto 精度，low/high 无等价映射时拒绝。Gemini 的 top_p 暂无经当前编码器声明的 topP 映射，本路径拒绝；不静默转发错误字段。函数历史参数须为完整 JSON 对象，call_id 不得重复，结果须关联前置且尚未返回结果的调用。普通响应的 Anthropic end_turn/stop_sequence/max_tokens 与 Gemini STOP/MAX_TOKENS 采用既有流式路径的 stop/length 语义，缺少终态或 Gemini 多候选明确失败；工具调用不能覆盖长度截断。Gemini JSON 优先保留原 modelVersion，缺失仍遵循既有模型回退边界，不据回退宣称已核实上游实际模型。Chat 流的用量仍只接受独立 choices=[] 事件；普通 choice 携带非空用量按原观察器合同拒绝，不新增另一套解析规则。

官方来源为 OpenAI Docs 检索返回的 responses-vs-chat-completions、function-calling、Responses streaming-events 及 create/retrieve 字段片段；当日官方站点直连 403 单独记录，不声称直接页面读取或真实账号通过。验收须覆盖真实回环 HTTP 三种跨协议上游、JSON/SSE、文本/图片/并行调用参数、未知字段拒绝且零上游请求、终态后坏帧/截断/超时/取消/停服、脱敏及请求/实际模型和用量归属。真实 SDK/账号/原生工具与跨平台另记，结果以交付记录为准。

I183在Chat客户端输出路径校验stream_options，并在四种上游路径中分离内部用量观察和客户端用量发布。跨协议只支持include_usage；include_obfuscation没有等价转换时明确拒绝。CRLF、多行data及UTF-8分片按完整SSE事件解析，完整校验后才发布；缺失用量保持未知。具体字段和终态边界见§20.2 I183，固定样例位于tests/fixtures/protocols/openai_chat/1/stream-policy。

实现：

- `AnthropicMessagesAdapter`
- `OpenAIChatAdapter`
- `OpenAIResponsesAdapter`
- `GeminiNativeAdapter`

协议适配器必须处理：模型字段、消息角色、工具调用、图片输入、Thinking 参数、流式事件、错误格式和 Token 用量。不影响请求语义的可选参数可按能力矩阵移除；图片、工具调用等影响语义的内容不受支持时返回明确错误，只有已定义且经用户允许的降级才能执行，不得静默丢弃用户内容。处理结果写入脱敏日志，兼容边界按第 20.2 节明确。

### 11.4 请求处理流程

1. 按已确认入口契约校验 HTTP 方法、路径、Content-Type 和来源要求。
2. 对所有 JSON 请求体设置大小限制，包含要求流式响应的请求；响应是否流式不决定请求体是否受限，分块上传也不能绕过累计限制。
3. 按工具契约的 `route_path_strategy`、基地址和协议后缀确定 `tool_id`，再验证回环来源、route token（若契约支持）和工具能力；不根据上游 Provider 或模糊路径猜测归属。
4. 解码为 `UnifiedRequest` 并执行能力校验。
5. 解析模型聚合别名或 Routing 上游选择，确定实际 Provider 和模型。
6. 获取熔断器放行许可，从密钥链读取凭据并构造上游请求。
7. 转换请求并发送；分别处理非流式响应和流式事件，编码回客户端协议。
8. 客户端取消或超时后停止转发、取消上游任务并释放连接与探测许可；已知用量仍按尝试记录。
9. 记录状态、完整耗时、各尝试模型与用量，更新健康状态；日志持久性按第 5.2 节的 1024 队列、100 条／250 ms 批量和缺口标记规则执行。

所有工具共用地址不意味着天然共享策略。请求归属使用第 22.11 节和工具契约声明的路径策略；`/agent-dock/<tool_id>/<protocol>` 仅是默认逻辑示例。路径缺失、工具 ID 未登记、原生追加路径无法核实或 route token（适用时）错误分别返回 `route_not_found` 或 `route_unauthorized`。工具配置中不得把根地址或 `PROXY_MANAGED` 当作通用凭据；路由 token 必须按第 10.2 节契约投影并按工具隔离。

HTTP 入口使用稳定错误体（非流式响应为 JSON，流式响应尚未发送响应头时仍返回 HTTP 错误）：

| 条件 | HTTP 状态 | 错误码 |
| --- | ---: | --- |
| 方法、路径或请求 JSON 无效 | 400 | `invalid_input` 或 `route_not_found` |
| 浏览器 Origin、route token 或工具认证失败 | 401 | `route_unauthorized` |
| Content-Type 不支持 | 415 | `unsupported_format` |
| 请求体超过累计上限 | 413 | `body_too_large` |
| 上游连接、DNS/TLS 或候选耗尽 | 503 | `upstream_unavailable` |
| 上游响应超时 | 504 | `upstream_timeout` |
| 上游明确拒绝、认证或参数失败 | 映射上游 4xx（不超过 499） | `upstream_rejected` |
| 路径、工具或协议未注册 | 404 | `route_not_found` |

错误体只包含 `code`、脱敏 `message`、`request_id` 和可选的白名单 `retryable`；不得回显 URL、Header、请求正文或上游原始响应。响应头已经发送后不能改变 HTTP 状态，协议适配器必须发出对应的终止错误事件并将最终尝试标记为失败或结果未知；不能把半截流伪装为成功。

I183的Chat流仅在上游EOF与终态校验均通过后发送一次[DONE]。失败时使用Agent Dock扩展SSE：data JSON含error.type=agent_dock_error、稳定code、常量message、param=null和request_id，不附[DONE]；此格式是本项目约定，不宣称为OpenAI官方已核实错误格式。客户端主动取消保留cancelled归属，超时等执行结果未知保留unknown，均不得在响应已发出后切换Provider重试。原生Responses继续I80专用终止格式。

I184将原生Chat普通JSON接入共用非流式分支：10MiB累计限制内读至EOF，经现有观察器校验身份、choice终态及用量后才发布；成功保留原始字节和未知字段。非null上游error、畸形、截断、超限或错误Content-Type返回脱敏HTTP错误，不先发送200或部分正文；这不扩展所有message内容语义。每个非空块刷新读取空闲时间，总预算仍从原逻辑请求开始计算。后台任务持有日志生产者，并监听客户端断开及停服，结束读取后完成取消/未知归属和排空；上游已经响应时不因客户端尚未收到响应头而重新执行。固定夹具见tests/fixtures/protocols/openai_chat/1/json-policy，详细边界见§20.2 I184。

| 配置 | 默认值 | 计时与边界 |
| --- | --- | --- |
| `first_byte_timeout_seconds` | 60 秒 | 从发送上游请求到收到响应头 |
| `idle_timeout_seconds` | 120 秒 | 任意有效协议事件重置，连接心跳不算有效内容 |
| `request_timeout_seconds` | 600 秒 | 包含所有尝试、退避和流式结束 |
| 请求体限制 | 10 MiB | 按解码前原始字节累计，超限返回 `body_too_large` |

超时、取消和错误一旦触发，必须有可观察终态；上游执行结果未知时不能按“未执行”处理。

### 11.5 故障转移规则

以下失败类型仅为重试候选，仍须满足重试安全条件、次数上限和流式发布边界：

- TCP 连接失败。
- DNS 或 TLS 连接失败。
- 请求超时。
- HTTP 429。
- HTTP 500、502、503、504。

禁止重试：

- 客户端主动取消。
- 已向客户端发送响应头或响应体后上游失败。
- 参数格式错误。
- 认证失败。
- 模型不存在或权限不足。
- 已知不具备安全重试条件的非幂等操作。

须区分连接前失败、确认未被上游接受、以及已发送但结果未知。客户端尚未收到响应头不能证明上游未执行或未计费；发送后超时、连接断开等未知结果按第 22.11 节返回 `upstream_result_unknown`，不再自动重试。候选耗尽返回最后一个稳定错误，并在日志中保留每次尝试，不隐藏可能发生的额外消耗。

按工具的 `routing_configs.max_attempts` 限制尝试次数，默认包含首次请求在内最多尝试三个 Provider。每次尝试使用独立 `attempt_id`，同一用户请求保持一个 `request_id`；分别写入 `request_logs`，请求结束时标记最终尝试。切换原因写入错误摘要，不能写入 Authorization Header。

### 11.6 熔断器

状态机：

```text
Closed → Open → HalfOpen → Closed
                  └──────→ Open
```

阈值保存在 `routing_configs`，各工具可以独立调整，默认值：

- 连续失败阈值：3。
- 冷却时间：60 秒。
- 半开状态（HalfOpen）探测并发数：1。
- 恢复成功阈值：2。

内存状态用于快速判断，SQLite 状态用于页面展示和重启恢复。SQLite 更新失败不能阻塞当前响应，但必须写入脱敏日志并在下次状态同步时修复。只有连接失败、DNS/TLS 失败、超时、429、500、502、503、504 计入连续失败；客户端取消、认证、参数、权限和模型不存在不计入。HalfOpen 同一时刻最多一个探测，连续成功达到 `circuit_success_threshold` 才回到 Closed。

## 12. 资源同步与项目配置

### 12.1 MCP 同步

I133 实施合同（2026-10-19，编码前登记，M1/M5/T13）：MCP 普通保存和 JSON 快照导入必须复用 `ExportSafetyService::write_json`，由正式服务接收系统凭据库，按凭据锁→SQLite 事务检查当前库存、已登记凭据及编码变体、既有认证语法，再检查返回值并在提交前复核。数据、绑定与操作收据同事务提交；读取凭据失败、库存变化、检测命中或最终核验失败均回滚，不回显认证值。Repository 的普通保存/导入事务入口必须接收同一检查器，子集快照替换/导入同样传入，不保留无检查器的写入旁路。已有槽位凭据保留与 pending 检查移入保存事务，防止读取后被替换；原生导入已有专用凭据计划不改为普通写入。共享认证参数检查补齐最后一项及 `--token=非空值` 等已定义凭据标志的内联形式，允许空占位与经过验证的原生引用映射。没有凭据库存时仍检查语法；批量导入任一命中不得提交部分对象。不会把明文自动迁入密钥链或删除历史污染；历史库治理、未知自由文本秘密、真实桌面/账号和跨平台仍不得宣称已验证。参数编辑提示与失败重试保留草稿；调用方及真实 SQLite、内存凭据库、故障注入和原生映射回归须随实现更新。结果另记交付记录。

I133 交付记录：I133 为 MCP 普通保存及 JSON 导入接入现有凭据检查会话，按凭据锁→SQLite事务核验库存、认证语法和已登记凭据编码变体；配置、绑定、返回值与收据在同一事务内检查，最终核验或收据写入失败整体回滚。补齐内联/末项认证参数检测，原生空占位及引用映射保持兼容，旧污染收据拒绝重放。新增8项后端回归，安全定向19项通过；完整 Rust lib 1079通过/34条件跳过/0失败（并发8，174.63秒）。前端构建、27项浏览器IPC/关闭替身交互及18组布局通过。历史库清理、未知自由文本秘密、真实Tauri/密钥链/账号及跨平台未验证，M1/M5/T13整项状态不提升。见 [MCP 写入凭据检查](验证/2026-10-19-MCP写入凭据检查.txt)。

I132 实施合同（2026-10-19，编码前登记，M1/M16）：MCP 新增与编辑使用 `/mcp/new` 和 `/mcp/:mcpID/edit` 独立 Hash 路由，列表保留导入、同步、凭据与批量操作。编辑通过现有 `mcp_get` 精确读取，不依赖列表分页/搜索；非法/nil/缺失/归属不符、失败和迟到读取明确处理。迁出原 McpForm，复用第三方 shadcn/ui，保存完整原生非敏感映射、凭据槽位声明和独立绑定 revision，不输入凭据正文、不执行服务或发布工具文件。现有绑定工具身份固定，新绑定允许选择未绑定工具，重复绑定在前端阻止且保留后端校验，提交期间全部控件锁定。保存经现有 `mcp_save`、SQLite CAS 与收据；同一请求原 ID 重试，修改请求换 ID，失败保留草稿及版本。重载/离页/历史/关闭复用全局守卫，成功清守卫后 replace 列表并重新查询实际状态。修复原槽位输入及绑定选择 key 随字段变化造成的焦点丢失；不会借此扩大原生投影或凭据兼容范围。验证与真实桌面边界另记交付记录。

I132 交付记录：I132 将 MCP 新增和编辑拆为独立 Hash 路由，复用 mcp_get 精确读取与 mcp_save/SQLite CAS/收据，不依赖分页列表；相同请求原 ID 重试、失败草稿及独立绑定版本保留，重载/离页/历史/关闭守卫和全部控件提交锁定已接通。第三方 shadcn/ui 原生映射完整保留，重复绑定校验、新绑定工具选择、槽位及选择后焦点已修复。16项后端通过/1项真实密钥链条件跳过，构建、26项浏览器替身交互、12项MCP同步和22项Provider回归及18组布局通过。真实桌面/账号/密钥链及其他平台未验证，M1/M16 整项仍未完成。见 [MCP 编辑独立路由](验证/2026-10-19-MCP编辑独立路由.txt)。

I123（Codex 原生 MCP，2026-10-19，实施合同；实现和证据另记）：限定 Windows、精确 Codex CLI 0.162.1、显式绝对 CODEX_HOME 及既有 config.toml。隔离原生 `mcp add/get/list --json` 确认配置为 `mcp_servers` TOML 表，stdio 使用 command/args/env，Streamable HTTP 使用 url/http_headers；导入只读取该表，其他顶层配置不导入。服务字段仅接受此固定子集，未知字段、显式 enabled、OAuth/bearer_token_env_var、环境引用/动态展开、cwd、超时与工具过滤整批拒绝；不将 CLI 的 get JSON 输出当配置格式，不把 SSE 转成 HTTP。导入允许 TOML 内联服务定义，发布仅支持标准 mcp_servers 表；整个 mcp_servers 是内联表或值时拒写，避免改写非受管节点的格式和注释。受管节点与历史发布语义相等才可更新/移除，无变化保留原字节；非受管表、权限、Provider 和注释保留。

复用原生导入的密钥链预览/提交、单条/批量发布、原 ID 恢复与按工具状态归属，禁止另建平行提交状态机。MCP 与 Provider 共用 `codex.config` 首写加密恢复点、规范路径锁和 pending 冲突边界；缺失 config.toml、重复 CLI、未知版本、凭据或归属失效均停止。生产 capability 只有在固定真实 CLI、受控 stdio/HTTP 初始化及工具发现、系统密钥链、安全发布/恢复联合验证后才开放；get/list 的配置读取成功不等于工具发现成功，回环模型响应不等于模型调用 MCP 或真实账号验收。官方文档页面本次返回 403，不作为已读取证据；实际固定二进制 help/原生产物为当前子集证据。移除最后一个服务时保留空父表以免删除用户注释，不承诺禁用后逐字还原，原始字节由独立加密恢复点保留。

I123 实施结果：Codex 契约 v5、原生 TOML 转换、共同导入/发布/恢复及独立页面已接通，无新增迁移或依赖。46 项 MCP 定向通过、4 条件跳过；1060 项完整回归中 1030 通过、30 条件跳过、0 失败（有限并发 8，155.49 秒）。原生正式服务/系统密钥链链验证共享首写点、stdio/HTTP 初始化与发现、三阶段 2/1/0 项模型 MCP 声明、快照一致、pending=0 及 9 个测试引用清理回读不存在。前端构建、Codex 导入/同步 22 组、Gemini 12 组及 Claude 20 组交互回归、JSON 导入回归、12 组布局检查通过；真实 Tauri、账号、其他平台和模型实际工具调用未验证。中途 Gemini 指纹格式选择与测试基线失败分别留证；完整证据见 [Codex 原生 MCP 同步](验证/2026-10-19-Codex原生MCP同步.txt)，M1/M2/M3/M4/T14 整项不提升。

MCP 正文保存于 `mcp_servers.config_json`，工具启用关系保存于 `mcp_bindings`，敏感字段引用保存于 `mcp_credentials`；三者必须按 MCP 稳定 ID 关联，删除 MCP 时由外键级联删除绑定和凭据引用。

保存或导入前，将已知认证字段及用户标记的环境变量、Header 凭据提取到密钥链，`config_json` 只保存非敏感内容与引用。同步到工具时在内存中解析引用，再按工具原生格式投影；不得将含认证信息的原始配置直接存入数据库。

同步流程：

1. 读取目标工具的当前配置。
2. 根据稳定 ID、名称、启动命令和地址识别已有 MCP。
3. 生成 Agent Dock 管理节点。
4. 合并已启用 MCP，保留未知节点。
5. 使用原子写入更新工具配置。
6. 写回同步哈希和时间。

批量启用和禁用先生成目标绑定，执行一次合并写入；文件发布成功后将绑定和快照一起提交，失败时保留待完成记录，避免页面启用状态与实际文件不一致。

每个适配器明确稳定 ID、原生名称、命令和地址的匹配优先级及冲突处理；不能仅因名称相同就覆盖未知节点。新增节点记录受管归属，更新与禁用只修改可证明受管的节点；同一目标连续同步两次应产生相同语义结果，第二次内容无变化时不重写。具体原生字段映射来自第 22.7 节契约；契约未验证或身份有歧义时只读并返回 `unsupported_version` 或 `path_conflict`。

I112（原生MCP导入，2026-10-19，实施责任：Agent Dock开发，M1/M2/M5，实施合同）：先支持固定Claude Code 2.1.220原生CLI实际保存的JSON `mcpServers`节点，stdio/http/sse三种传输；输入为用户明确选择的JSON二进制，不自动遍历原生目录，不执行服务器或联网。版本来源仅证明该格式子范围，不开放MCP原生同步或其他工具契约。根节点的其他设置不导入；服务节点未知字段、重复JSON键、歧义传输、动态`${...}`展开、带凭据URL和超限输入明确拒绝，不静默丢弃。映射保留命令、参数、传输和env/header名称；所有非空env/header值及已知认证参数提取为独立密钥链槽，空值明确保留。未识别秘密仍受当前凭据与认证语法检查，不宣称识别任意自由文本。

导入归一化扩展既有McpConfig的可选nativeOptions（缺省不输出），保存传输、环境/Header到槽位映射及认证参数索引/前缀，不保存秘密值。旧记录和旧快照省略该字段仍兼容，新字段不为旧读取器隐式降级；不理解字段的版本必须整批拒绝。编辑/快照必须保留并验证映射，不得编辑后丢失；槽位删除/改类型不能破坏引用。当前原生导入配置允许编辑名称、描述、同传输命令/URL和绑定，参数及槽位结构保持只读，结构变更需重新导入；凭据值通过既有密钥链入口维护。预览仅在内存保留秘密并返回不含值的候选，TTL十分钟、最多4份、源输入累计8MiB，每份最多2MiB和200节点；这些是输入预算而非总堆内存承诺。后台到期、清除或应用状态释放时销毁候选，重启需重选输入。确认携带原预览句柄与所选节点，每次均新建对象，包括同名或相同连接，不做隐式覆盖、合并或去重；此策略与Agent Dock非敏感快照的完整连接去重相区分，页面须在确认前说明。

确认导入须先在operations/credential_pending_operations登记非敏感新对象计划和全部新引用，再写密钥链并逐项回读，最后在单SQLite事务中提交全部MCP、槽位引用和完成收据；任一步失败不能把部分MCP作为完成。提交前中断只清理该计划的新引用，不凭剩余凭据猜测成功；清理失败保留原操作待恢复，启动和产品入口按原ID恢复。已提交不回滚，返回收据但不重放秘密。原生文件不写入，导入成功只代表Agent Dock本地对象/凭据入库，工具同步另行确认。准备和密钥链阶段提供真实工作量及安全取消，最终数据库提交不强制中断；长任务、主窗口限制、错ID/过期回执及草稿保护按既有模式实现。原生格式证据来自随机CLAUDE_CONFIG_DIR下的真实`mcp add-json --scope user`，格式核对不启动MCP、无真实账号；实现和联合验证另记，不把合同当已完成。

I112实施结果：新增Application原生解析/内存预览服务和Repository整批凭据计划，主窗口二进制IPC、类型化API及独立`/mcp/import`页面已接通；Domain仅保留配置/映射及校验。env/header使用名称列表到槽位的映射，空值与认证参数空占位保留；旧配置缺省序列化不变。复用共享检查器的原值/Base64/URL编码/UTF-16等模式，源输入最多2MiB、匹配模式累计4MiB、匹配器最多64MiB、每节点最多16凭据槽；短值与非敏感字段碰撞也保守拒绝，不承诺识别任意秘密。原库存检查在准备前完整复核，登记自身pending后仍逐值复核原凭据和新引用；全程保持本应用凭据锁，不能排除系统外部写入在最终复核后的竞态。持久化计划按规范化JSON比较，取消与最终完成在同事务仲裁；数据库收据失败整批回滚，清理失败原ID保留，未知/其他类型恢复ID明确拒绝。原ID已完成仅回执，不重新写密钥链。

真实Windows Claude Code 2.1.220生成三种传输的配置，SQLite/系统密钥链联合导入、回读及随机测试引用删除核实通过。新增13项普通测试，MCP相关20通过/1条件忽略、共享安全11通过、快照相关115通过/1条件忽略；系统密钥链测试显式1通过。第三方shadcn/ui组件及真实Hash路由在显式API替身下通过选择/取消/恢复/草稿与忙碌保护、编辑映射保留，四种主题/宽度最低对比度4.74/6.94，键盘取消恢复焦点；前端构建通过。未自动发现原生目录、未运行MCP服务、未发布工具配置；macOS/Linux、其他工具/版本、真实Tauri文件选择及退出/崩溃恢复联合链、十分钟实际到期时序未验收。便携快照沿用设备路径和名称唯一性门禁，同名导入节点须先改名；跨设备仅携带映射，凭据需本机重新关联。M1/M2仍未完成，M5不提升整项状态。见[原生MCP导入](验证/2026-10-19-原生MCP导入.txt)。

I113（MCP 原生同步，2026-10-19，实施责任：Agent Dock 开发，M3/M4/T14，实施合同）：首个写入子范围限定 Windows、Claude Code 精确版本 2.1.220、显式绝对 `CLAUDE_CONFIG_DIR` 下已存在的 `.claude.json` 用户级 `mcpServers`。默认用户路径、新建文件、项目级/本地级、多工具批次及其他版本/平台不开放。沿用 I112 实际 CLI 保存格式；原生读取须另记隔离证据。手工无凭据配置的 command 明确采用 stdio、URL 明确采用 http；手工凭据缺少字段映射时拒绝，原生导入配置按三种传输及槽位映射恢复。动态变量拒绝，不执行用户 MCP 命令，也不返回节点秘密正文。

每个新节点固定命名为 `agent-dock-<MCP UUID>`，不认领同名未知节点，不覆盖导入前的原服务。归属依据是 `operations` 中该 MCP/工具/规范化目标最新已提交同步收据，保存原非敏感配置、绑定状态及密钥链引用；不持久化凭据正文、单独秘密摘要或节点明文。更新/删除前用该收据和可读引用重建原节点，语义完全匹配才修改；未知同名或外部改动停止，其他设置和 MCP 节点保留。原节点已不存在时允许按当前绑定新增或确认禁用，无需恢复旧秘密。有效投影存在期间阻止删除 MCP 及轮换/清除凭据；先禁用并同步移除全部受管节点，再编辑凭据、启用和同步。外部直接修改密钥链导致旧节点无法证明时停止，需人工核对和移除旧节点；不以新值盲覆盖。此范围限制须在页面告知，不宣称任意凭据轮换闭环。

预览只返回节点名称、增/改/删/不变、源版本、配置文件哈希及精确 CLI 来源版本，不返回正文。执行固定 UUID v4、双版本 CAS、预览哈希和 CLI 来源修订；同原 ID 完成只回执，参数不一致拒绝。凭据锁→备份锁→规范化目标锁持有至终态，复用按路径跨进程协调、节点级指纹及最多三次安全重算。发布前登记完整 pending 和非敏感归属目标，首写恢复点及每次回滚恢复点均加密并验证；临时文件、fsync、原子发布、读回后与操作终态同 SQLite 事务提交归属收据。无变化也登记真实收据，不重写文件。失败保留原 ID 和恢复依据，启动仅分类待恢复，用户确认后通过既有配置回滚器恢复；未发布目标不变，提交失败不自动假成功。预览可离开或取消；执行从恢复点准备到原子提交保持不可强制取消，界面显示真实持久阶段及原操作 ID，可在失败后刷新并确认回滚。现有批量启停仍只修改数据库绑定，须显式逐工具同步；M4 的完整原子批量原生启停尚未完成。

I113 实施结果：新增 Application 原生节点投影/同步服务与 Repository 归属收据查询、源 CAS 和最终提交，主窗口 `mcp_tool_sync_preview/execute`、类型化 API 与独立 `/mcp/sync` 接通。旧 `mcp_sync` 因缺少审查依据继续拒写并提示新流程。正式 Claude 契约升至 v4，MCP 能力只开放本节精确范围；默认路径、新建文件、项目/本地级、其他工具/平台继续拒绝。同数据库首次恢复点绑定原规范化路径，切换覆盖目录不会自动重关联；需要新路径的流程仍待设计和验收。生产服务、真实 CLI 读取和系统密钥链联合验证通过；MCP 29 项普通通过/2 条件忽略、配置相关 61 项通过/2 条件忽略、浏览器 10 组 API/关闭事件替身交互及四种主题/宽度对比度检查通过。真实 Tauri/跨平台/强杀重启/多工具批量原生启停不在已验证范围；M3/M4/T14 均未完成，M4 原绑定事务的完成措辞按整项验收更正。证据见 [MCP 原生同步](验证/2026-10-19-MCP原生同步.txt)。

I114（按工具批量 MCP 原生启停，2026-10-19，实施责任：Agent Dock 开发，M4/M3/T14，实施合同；验证结果另记）：在 I113 已验证的单工具、单用户文件范围内，一批接受 1～32 个不同 MCP 的目标启用状态及各自 MCP/绑定版本，必须已经存在绑定。整批只生成一个配置文件目标、一个 UUID v4 操作和一次合并发布，不逐项调用单条同步。先审查全部节点的增/改/删/不变，任一项不满足归属、凭据、版本或文件约束则整批拒绝。配置文件发布且读回成功后，在同一 SQLite 事务核对全部来源、更新实际变化的绑定版本、更新 tool_snapshots 完整文件哈希（mcp-user-v1，不保存节点正文）与首写恢复点引用、保存全部归属收据和提交终态；失败时绑定不变，文件可能已经发布，须保留原操作恢复并在界面明确提示。无变化的绑定不递增版本；无文件变化不改写文件。批次归属为 mcp_sync/tool，遵循既有工具配置操作的空 ownerId（工具标识在 pending.tool_id 与全部归属来源中，ownerId 类型仍为可空 UUID），收据保存非敏感 ownershipList，与 I113 单条收据统一按 MCP/工具/目标取最新成功记录。任何未完成批次涉及的 MCP 均阻止删除和凭据轮换；回滚沿用同一加密文件恢复点，不撤回未提交的绑定。启动中断分类、路径锁、最多三次重算及非协作写入竞态边界不变。前端沿用独立 /mcp/sync 的批量模式，明确选择服务和目标启停状态、预览、二次确认、真实持久阶段和原 ID 恢复。其他工具、默认/新建路径及多工具文件组不因此开放。

I114 实施结果：主窗口 mcp_tool_batch_preview/execute、类型化 API、独立 /mcp/sync 批量模式和原 ID 恢复接通。8 项新增普通测试随 37 项 MCP 定向回归通过，配置相关 61 项通过；真实 Windows CLI/系统密钥链/正式服务批量启停两个服务及文件快照一致性通过，7 个测试引用已清理。前端构建、批量与单条各 10 组 API/关闭事件替身交互及 4 组深浅主题/宽度检查通过。完整 Tauri、真实 32 服务性能、强杀重启和跨平台仍未验收，M3/M4/T14 保持未完成。详见 [MCP 批量原生启停](验证/2026-10-19-MCP批量原生启停.txt)。

I114 的单条与批量最终提交均更新 `tool_snapshots` 的完整文件快照与首写恢复点引用，和归属/绑定/操作终态处于同一事务；快照没有节点正文，不根据 CLI 能读取文件推断 MCP 服务已连接或重启已完成。`mcp-user-v1` 与 Provider 投影标记区分，原 Provider 受管字段和路由资格不变。

I122（Gemini MCP 原生同步，2026-10-19，实施责任：Agent Dock 开发，M1/M2/M3/M4/T14；实施合同，结果另记）：扩展 I112/I113/I114 的现有安全管线到 Windows Gemini CLI 0.64.0、显式绝对 GEMINI_CLI_HOME 下既有 `.gemini/settings.json`。固定精确 npm 源码的 `mcp add`、`list`、核心传输/发现逻辑及隔离正常会话已证明 `command/args/env`、`type=http|sse + url/headers` 格式；普通 stdio 可带 `type=stdio`。现有导入器支持的共同字段子集可直接导入 Gemini 的此类 JSON；旧 httpUrl、timeout/trust/工具过滤、动态变量及其他未建模节点字段继续整批拒绝，不丢弃后声称兼容。其他设置与未知非受管节点保持原值。

单条/批量输入沿用资源/绑定修订、CLI 修订、文件摘要、UUID v4 和确认，不接收任意目标路径或发布正文。节点 UUID、凭据槽位、逐节点归属、最多三次安全重算、加密恢复、pending、同事务快照/绑定/终态及原 ID 回滚沿用既有管线。MCP 与 Gemini 认证投影共用同一个 settings.json，固定路径标识统一沿用 `gemini_cli.auth_settings`，首写恢复点必须复用。I122 回归核实当前 I64 认证预览同样要求两份原生文件已存在，不能假设它曾初始化缺失 settings.json；不存在的原文/恢复基线继续拒绝，不扩大初始化兼容范围。跨功能写入持有相同规范路径锁、共用 pending 冲突检查并保留对方字段，不创建第二份“原始”文件状态。

MCP 状态查询新增按工具及单条资源/批量类型核对持久归属；相同 MCP UUID 跨工具、空 ownerId 的批量操作或错类型均不能借通用状态显示成功。独立 `/mcp/sync` 使用第三方 shadcn/ui 选择工具，保留草稿/忙碌保护、目标与恢复原 ID；原子提交不强行取消。应用只承诺安全配置发布，原生用户/项目/系统策略、信任与允许名单仍由 Gemini 执行，界面要求在原工具核实状态。

原生预探测的正常会话 exit 0，并对三种传输实际初始化/列出工具；认证 Header、环境与参数均由本次回环/stdio 夹具核实。当前精确原生默认主 agent 工具集合未向本次模型请求暴露 MCP 工具，不能据此宣称模型已调用或遵从 MCP。`mcp list` 在当前 Windows/Node 24.19.0 下打印三条 Connected 后发生 libuv 断言退出，保留失败，不把该命令算作通过；正常会话发现证据独立记录，不能修补第三方 CLI 或修改用户 ACL 掩盖此问题。正式 capability 开放须通过同一生产文件的正式服务、原生正常会话、系统密钥链与共享恢复点联合验证；本次结果见下段。默认/新建路径、其他版本/平台、真实账号/Tauri、模型工具执行及强杀恢复另行验收。

I122 实施结果：现有发布/投影/导入器已接通 Gemini，新增路径标识选择与主窗口按工具状态查询，不增加平行解析器、迁移或依赖。MCP 与认证首写恢复点唯一复用、非受管节点保留、单/批交替、持久归属拒绝、SQL 故障后原 ID 恢复与安全收据通过定向验证（41 通过、3 条件忽略）。正式原生正常会话验证三种传输初始化/发现、HTTP 单独禁用及全禁用不加载；测试系统密钥链引用清理回读不存在。第三方 shadcn/ui 工具选择和独立路由的 12 组 Gemini 交互、20 组 Claude 回归及 8 组布局检查通过；有限并发全库 1025 通过、29 条件跳过，默认并发的 2 项路由失败与单独复核记录分别保留，不宣称修复该不稳定性。不存在原文的历史基线不在当前生产范围，保持拒绝，不将测试假设当已支持。完整证据及未验证边界见 [Gemini 原生 MCP 同步](验证/2026-10-19-Gemini原生MCP同步.txt)；M1/M2/M3/M4/T14 整项不提升。

### 12.2 Prompt 同步

I134 实施合同（2026-10-19，编码前登记，M8/M15/M16）：Prompt 新增和编辑分别使用 `/prompts/new`、`/prompts/:promptID/edit` 独立 Hash 路由，复用已注册的 `prompt_get` 并补齐前端类型化读取，不依赖列表分页。非法/nil/缺失/错误归属、读取失败和离页迟到结果明确处理；复用第三方 shadcn/ui 和现有表单字段，正文按原字节提交，保留类型、全局启用、工具绑定的独立 revision 与 sortOrder。已有绑定身份（工具与目标路径）固定，包括 revision=0 的绑定；新增绑定可选工具和相对路径，不把身份修改伪装成旧绑定更新。重复键校验使用 Set.has/add，目标输入使用稳定 key 保持焦点；保存时锁定全部 Radix 与普通控件，一次最多20项。后端沿用 `PromptService::save` 的凭据检查、SQLite CAS 和收据，同一请求原 operationId 重试，草稿变化换新 ID；失败保留正文/版本/请求。重载/返回/历史/关闭经过现有未保存守卫，提交阶段不可离开，成功清守卫并 replace 列表重查真实状态。表单不存储浏览器草稿，不新增明文凭据入口，不发布原生指令文件；工具同步仍使用已核实的独立发布流程。真实 SQLite 重开/冲突/回滚、浏览器交互与主题/宽度验证和未验证边界另记交付记录，不提升全部原生兼容的整项状态。

I134 交付记录：I134 将 Prompt 新增/编辑拆为 /prompts/new、/prompts/:promptID/edit 独立 Hash 路由，前端接通既有 prompt_get 精确读取及 prompt_save，不依赖列表分页。相同请求原ID重试、失败草稿、服务/绑定独立版本、BOM/CRLF原正文和排序保持；重载/返回/历史/关闭守卫及全部控件提交锁定接通。迁出真实shadcn/ui表单，修复重复绑定检查、revision=0既有绑定身份、动态输入焦点和类型标签；UTF-8正文超限/空字符本地拒绝。22项后端通过/1项真实CLI密钥链条件跳过，构建、26项编辑交互、13项Gemini原生导入、9项来源审查、27项MCP回归及18组布局通过。浏览器IPC/关闭使用替身，真实Tauri/账号/系统密钥链和其他平台仍未验证，M8/M15/M16整项仍未完成。见 [Prompt 编辑独立路由](验证/2026-10-19-Prompt编辑独立路由.txt)。

支持 `CLAUDE.md`、`AGENTS.md`、`GEMINI.md`、Hermes 的 `MEMORY.md` 和 `USER.md` 等文件；后两者只有在 Hermes 契约声明路径、标记或整文件归属后才能写入，否则只读导入。将 Prompt 同步发布到工具文件前：

1. 检查编辑器是否有未保存草稿。
2. 读取外部文件并计算哈希。
3. 将外部内容保存为数据库版本或备份。
4. 合并启用的 Prompt。
5. 原子替换文件。
6. 更新该工具、目标路径对应的 `tool_snapshots` 哈希和同步状态；只有重新导入来源时才更新 Prompt 的来源哈希。

Prompt 合并须使用可识别的受管片段或等价归属机制，明确顺序、分隔、外部编辑和重复同步规则；文本格式默认使用稳定的 `<!-- agent-dock:prompt:<id>:begin -->`／`<!-- agent-dock:prompt:<id>:end -->` 标记，工具契约不允许标记时该目标只读。不能每次向全文无条件追加。禁用只移除本资源拥有的片段；无法证明归属时停止覆盖并提示重新导入。外部内容保存为可恢复正文或备份，“数据库版本”不能仅指 `updated_at` 或哈希。

离开编辑页时，若草稿哈希与已保存哈希不同，必须二次确认。

I115（Prompt 原生同步，2026-10-19，实施责任：Agent Dock 开发，M8/T14，实施合同；结果另记）：先接通已取得原生加载证据的 Windows Claude Code 2.1.220、显式绝对 CLAUDE_CONFIG_DIR 下既有用户 CLAUDE.md。其他工具/版本/平台及默认/新建路径继续按同一目标推进，未取得证据前不开放。输入只接受工具枚举、固定相对目标 CLAUDE.md、预览来源摘要/文件哈希、CLI 修订、新 UUID v4 和明确确认，不接受任意本机路径或正文。一次同步采集该目标的全部 Prompt 及绑定，按 sort_order、Prompt UUID 排序；全局 enabled 与绑定 enabled 同时为真才发布。

完整受管区以 `\n<!-- agent-dock:prompts:begin -->\n` 开始、以 `<!-- agent-dock:prompts:end -->\n` 结束，内部每资源仍用既定 UUID begin/end 标记。区外 UTF-8 字节（含 BOM/CRLF）原样保留，稳定 LF 分隔在受管区内；整区重新生成使顺序确定且不产生重复空行。空启用集合移除整个受管区，留下区外原文。正文不能包含保留的 agent-dock 标记；原文件中出现未知、重复、截断或嵌套标记均拒绝。归属凭最新 committed prompt_sync/tool/目标收据中完整受管区哈希和各资源块哈希证明；没有收据的相同内容也不认领，外部编辑受管区停止覆盖并要求人工核对。区外外部编辑最多三次重算，沿用路径锁和非协作写入竞态边界。

预览只返回来源/文件摘要、各资源增改删/不变与排序变化，不返回外部正文。来源摘要覆盖目标全部资源正文版本、内容、全局/绑定启用状态和顺序，执行与最终提交都重新采集核对；只写当前凭据和认证语法检查通过的启用正文。数据库只保存非敏感 manifest/完整文件快照与加密恢复点索引，不复制工具原文。首写原始恢复点与每次回滚均加密；准备前持久化 pending，临时文件/fsync/原子发布/读回后将 tool_snapshots、归属及操作终态同事务提交。Prompt 的 source_hash 不因同步而更改；无变化不改写工具文件。中断在启动分类待恢复，沿用原操作 ID 和既有配置回滚器；失败不显示原生生效，CLI 加载正文也不代表真实账号或模型已服从指令。独立 /prompts/sync 使用第三方 shadcn/ui，保留草稿、提交阶段/关闭保护与二次确认，原子发布不强行中断。

I115 实施结果（2026-10-19）：上述限定范围已接通 Domain/Markdown 合并/Repository/Application/主窗口 IPC/独立 shadcn/ui 路由，复用既有加密恢复与发布状态机。Prompt 普通定向16项、配置61项、MCP37项、前端构建、11组浏览器显式API替身和4组深浅主题/宽度检查通过；正式服务/真实Claude CLI/Windows系统密钥链联合验证确认加载与禁用、原文保留、快照哈希一致、pending为0，3个测试密钥链引用已清理并回读。真实账号、Tauri与其他工具/平台、默认/新建/项目范围不扩大；M8/T14保持未完成。证据见 [Prompt 原生同步](验证/2026-10-19-Prompt原生同步.txt)。

I116（Prompt 外部编辑重新导入，2026-10-19，实施责任：Agent Dock 开发，M8；实施合同，结果另记）：复用 I115 Windows/Claude Code 2.1.220/显式绝对目录/既有 CLAUDE.md 范围，提供独立 /prompts/source。只审查并重新导入最新成功收据中已知 UUID 的完整受管段落，不认领区外原用户正文；无归属、段落新增/删除、未知/重复/截断标记、空正文或超限整体拒绝，保留原文件与数据库。允许已知段落正文和顺序的外部修改，预览展示本机/来源正文差异；全部输出先经当前凭据与认证语法检查，区外正文不经 IPC 返回。

请求只接受固定 selection、预览文件哈希、全部本机来源/原归属摘要、CLI 修订、UUID v4 和确认；不接收路径或正文。执行重新读取文件、来源和最新归属，持有凭据锁与规范化目标锁，检查目标无 pending，最终 SQLite 事务再次核对本机来源与文件哈希；同事务更新已知资源正文、来源路径/文件 source_hash、正文变化的资源 revision、绑定顺序/相应 revision、完整文件快照、最新整区归属及非敏感幂等收据。快照记录实际 file_hash、按导入后全部启用资源计算的 desired_hash 和 last_imported_at；两者不同继续 pending，不能把重新导入显示成工具已同步。保持资源和绑定的启停状态，不改写工具文件，不复制区外原文，不将正文放入操作 cursor；事务失败全部撤回，同 ID 重放返回原非敏感结果。来源摘要覆盖全部目标绑定及旧归属，已不存在或被本机修改的资源须重新预览。

普通编辑只更新正文，contentHash 始终由正文计算；source_hash 表示已重新导入来源文件摘要，仅重新导入更新，旧无 source_path 的历史哈希不作为原生来源证据。完整快照导入替换正文时解除旧本机来源路径/摘要，保持原正文则保留，跨设备不导出或重建本机来源路径。重新导入后可回到 I115 预览并安全发布；取消审查不修改任何持久内容。原生新资源发现/导入、区外全文接管、段落添加/删除的归属决议及其他工具继续按 M8 全范围推进，此增量不把它们标为支持。

I116 实施结果（2026-10-19）：来源读取/双栏差异/全部已知段落重新导入及独立 /prompts/source 已接通。来源哈希与正文哈希已分离，完整快照替换正文时解除旧设备来源；文件快照的实际/期望摘要分开，差异仍 pending。23 项 Prompt 普通定向和 167 项完整快照相关回归、构建、9 组浏览器显式 API 替身及 4 组主题/宽度检查通过；真实 Windows CLI/系统密钥链/正式服务验证外改重新导入后载入新正文、文件不变及后续禁用，3 个引用全部清理。整项 M8/T14 和其他工具/平台/默认/新建/初始全文导入不提升，见 [Prompt 外部编辑重新导入](验证/2026-10-19-Prompt外部编辑重新导入.txt)。

I117（Prompt 明文写入检查，2026-10-19，实施责任：Agent Dock 开发，M8/T3/T4，实施合同；结果另记）：普通 Prompt 新增/编辑、JSON 批量导入和绑定启停，以及深度链接 Prompt 导入和旧四类配置快照导入，复用 I32/I33 当前受管凭据及明确认证语法检查。凭据锁从采集库存持有到 SQLite 事务提交；写入前检查全部请求字符串，事务内检查返回值并复核凭据库存/代次和密钥链值，任一失败撤回本事务资源、绑定和正文收据，批量不部分成功。旧快照已登记的父操作可仅保留非敏感失败状态，不保存被拒正文；不改写工具文件、不替用户自动删除旧正文。旧正文经绑定启停进入新操作收据时同样检查，发现认证材料要求先清理正文。缺失引用、待恢复凭据和密钥链不可用均失败关闭；幂等重放仍检查返回内容，不因旧收据绕过安全门禁。JSON IPC 格式和确认/版本规则保持兼容。检查只能识别本机已登记秘密的既定编码及明确认证语法，不能检测任意未登记的自由秘密，也不能排除不参与应用锁的外部密钥链修改竞态；不把此增量视为初始原生导入或 M8 整项完成。

I117 补充边界：深度链接导入预览在登记 nonce 前检查 nonce 与载荷，三类导入预览共用同一凭据锁及事务，拒绝时不生成预览记录；已有 Prompt 预览的确认执行仍重新检查载荷。新 Prompt 正文收据在 Repository 写入前先检查完整返回视图，不能先把历史正文或绑定中的认证材料复制进收据再仅依赖事务回滚。凭据库存和密钥值在资源写入前、终态提交前各核实一次；复核失败撤回事务，不承诺擦除旧版本已写入的正文或 SQLite 历史页。I117 同时影响 T19 的旧四类快照导入边界，不改变完整 profile 与云同步协议。

I117 实施结果（2026-10-19）：普通 Prompt 保存/JSON 导入/绑定启停、深度链接预览和 Prompt 确认导入、旧四类快照导入已复用共享内容检查；正文收据写前扫描、写入前及提交前凭据库存/值复核与同事务回滚接通。新增 10 项行为回归随完整 Rust 库套件通过：1000 通过、24 条件跳过、0 失败（157.59 秒），格式/差异检查通过。测试使用隔离数据库、合成秘密和内存凭据库；本轮未验证真实 Tauri/系统密钥链/原生 CLI/跨平台，不清理历史正文、不改变云协议或原生兼容范围。M8/T3/T4/T19 保持未完成，证据及修正历史见 [Prompt 明文写入检查](验证/2026-10-19-Prompt明文写入检查.txt)。

I118（Prompt 原生初始导入与接管，2026-10-19，实施责任：Agent Dock 开发，M8/M15/P8/T14，实施合同；结果另记）：补齐 Windows Claude Code 2.1.220、显式绝对 CLAUDE_CONFIG_DIR 下既有 CLAUDE.md 的初次发现/正文预览与导入。独立 /prompts/import 只提交固定 selection、全部本机来源与旧归属摘要、文件哈希、CLI 修订、UUID v4 和明确确认，不接收任意路径或正文。首次导入限定无 agent-dock 保留标记、无当前受管区归属且尚无本机来源资源的完整 UTF-8 用户文件；允许 UTF-8 BOM/CRLF，非空正文不超过 1 MiB，拒绝认证材料、控制字符、未知/截断标记和重复来源。空文件、已接管目标以及原生默认/新建/项目路径、其他工具/版本/平台按后续范围推进，不用上传纯文本冒充工具发现。

确认一次执行“导入并接管”：原文进入新的本地 Prompt（稳定 ID 为本次操作 UUID），以同一 UUID 绑定目标并启用；所有已启用目标资源仍按绑定顺序合并。原全文只迁入一个新受管段落，不作为区外正文再次保留，BOM 仍在文件起始位置；CRLF 正文按既有受管 LF 合并规则投影。UI 必须明确整文件将转为受管正文、随后禁用会移除它，首写原字节有加密恢复点，不把接管写入隐藏在“只读导入”文案中。导入后可直接沿用普通编辑、工具同步、禁用和 I116 外改重新导入，不能每次同步再次复制初始正文。

复用 I115 的凭据→备份→规范化目标锁、全部来源 CAS、CLI 租约、加密首写/本操作回滚恢复点、临时文件/fsync/原子发布与逐文件事实记录。首次全文接管把全部原文字节视为受管基线；任何外部修改均停止，不做区外合并。新资源正文只在发布完成后的 SQLite 事务入库；资源、绑定、source_path/初始来源文件摘要、完整文件快照、归属和非敏感终态收据同事务。pending 只保存 UUID/摘要/路径与归属，不保存原文；发布前失败保持原文件，发布后或数据库失败保留原 ID 和加密恢复点，启动分类及明确回滚沿用配置恢复器，不预先创建虚假成功资源。复用 prompt_sync/tool 操作归属，新增 pending 类型 prompt_native_import；原子阶段不强行取消。成功收据重放不再读取旧来源或重复发布，回滚收据不能显示成导入成功。独立页使用第三方 shadcn/ui，预览/确认/原 ID 状态和恢复入口、草稿/导航/关闭保护必须形成产品闭环。真实 CLI 读取同一迁入文件、编辑后原文只出现一次和禁用移除须分别留证，不能仅以标记格式测试代替端到端验证。

I118 实施结果（2026-10-19）：Windows Claude Code 2.1.220 显式绝对目录中既有 CLAUDE.md 的发现/正文预览/明确全文接管、后续编辑/禁用及独立 /prompts/import 已接通；首次原文只迁入一次，加密恢复、完整原文外改拒绝、文件发布后资源/绑定/来源/快照/归属同事务及原 ID 回滚具备证据。完整 Rust 1033 项中 1008 通过、25 条件跳过、0 失败；前端构建、10 组浏览器显式 API/关闭替身及 4 组主题/宽度检查通过。真实 Windows CLI/正式服务/系统密钥链联合验证通过，4 个测试引用清理并回读不存在。其他工具/版本/平台、默认/新建/项目目标、真实 Tauri/账号及强杀恢复尚未完成或验证，M8/M15/P8/T14 保持未完成。见 [Prompt 原生初始导入](验证/2026-10-19-Prompt原生初始导入.txt)。

I119（Codex 用户 Prompt 原生管理，2026-10-19，实施责任：Agent Dock 开发，M8/M15/P8/T14；实施合同，结果另记）：将 I115/I116/I118 的安全管线扩展到 Windows Codex 0.162.1、显式绝对 CODEX_HOME 下既有 AGENTS.md。目标只能为固定用户文件，默认/新建/项目文件及其他版本/平台仍须各自核实。原生隔离请求已证明用户 AGENTS.md 自动载入，AGENTS.override.md 会替代它；因此发现任意同目录 AGENTS.override.md（包括空文件、目录或链接）都拒绝预览/发布/来源重新导入，并在投影重算、发布前与终态再次核实，不宣称能改变更高优先级项目或启动参数。Codex 完整目标文件（含区外正文与标记）上限 1 MiB，防止静默裁剪，单资源/数量预算仍沿用既有上限。正式 capability 开放须经相同生产发布文件、真实 CLI 与系统密钥链联合验证；官方 OpenAI 文档本轮搜索/正文请求均 403，不能把未读取页面列为证据。

复用受管区归属、区外字节保留、明确初始全文接管、加密首写/回滚、路径锁、CLI 来源/选用修订、外改重算和 pending/原 ID 回滚。路径标识及恢复点按工具分别使用 claude_code.prompt_user / codex.prompt_user，不能跨工具复用原始恢复点或收据。初始导入专用状态继续核对证明、工具/文件和终态收据；旧 Claude 请求哈希与收据保持兼容。三个独立页面 /prompts/import、/prompts/sync、/prompts/source 用查询参数 toolId 选择工具，切换与来源页前往同步都保留工具归属，草稿/忙碌导航保护一致，使用第三方 shadcn/ui。现有通用状态接口不推断来源操作的工具，来源重新导入和工具同步须通过专用状态查询确认原工具；错工具/错操作类型拒绝。确认输入仍仅传固定 selection、双摘要、CLI 修订与操作 UUID，不增加任意路径或前端正文写入。

I119 实施结果（2026-10-19）：已接通上述限定 Codex 目标的普通同步、初始全文接管和已知段落来源审查，三个独立页面使用第三方 shadcn/ui 目标选择与按工具状态/恢复。覆盖文件与最终 1 MiB 预算在预览和发布中执行，双工具原始恢复点分离。完整 Rust 1040 项中 1014 通过、26 条件跳过、0 失败；正式原生 CLI/Windows 系统密钥链链路四次请求验证原文一次/编辑替换/来源替换/禁用移除，4 个测试凭据引用清理读回；前端构建、13 组 Codex 交互、9 组共享 Claude 来源回归和 4 组主题/宽度检查通过。其他版本/平台与默认/新建/项目目标、真实桌面/账号等仍待完成或验收，M8/M15/P8/T14 保持未完成。证据见 [Codex 原生 Prompt 管理](验证/2026-10-19-Codex原生Prompt管理.txt)。

I120（Gemini 用户 Prompt 原生管理，2026-10-19，实施责任：Agent Dock 开发，M8/M15/P8/T14；实施合同，结果另记）：沿用 I115/I116/I118/I119 的发布与恢复管线，新增 Windows Gemini CLI 0.64.0、显式绝对 GEMINI_CLI_HOME 下既有 .gemini/GEMINI.md。目标选择固定为 gemini_cli/GEMINI.md，不接受任意路径或前端发布正文；原文/受管区归属、双摘要、CLI 修订、凭据检查、加密首写/回滚、临时文件/fsync/原子发布、pending 与原 ID 恢复保持相同语义。工具路径标识为 gemini_cli.prompt_user，恢复点与 Claude/Codex 隔离。最终完整文件上限 1 MiB 是本适配器已验证的安全预算，不推断为 Gemini 的原生硬上限；包含区外正文与管理标记，预览及发布均检查。

官方 GEMINI.md 指南及固定 npm 0.64.0 源码表明用户指令与项目上下文分层合并。本轮精确二进制探测确认：用户 context.fileName=CUSTOM.md、项目 context.fileName=PROJECT.md 时，原生 setGeminiMdFilename 会追加保留默认 GEMINI.md，用户默认正文仍恰好加载一次；不能照搬 Codex 的覆盖文件拒绝规则。只管理固定全局 GEMINI.md，不改 settings.json/.env，不关闭其他上下文，也不承诺模型服从或清除既有会话的上下文缓存。导入后新会话读取；首次整文件接管继续明确告知禁用会移除接管正文。相对 @import 仍由原生工具以原文件目录解析，不递归迁移或管理依赖文件。

输入输出及失败沿用固定 selection、UUID v4、全部本机来源摘要/文件哈希、CLI 修订和确认；工具/文件/操作类型不符、无归属受管区、秘密、超限、文件外改、失效 CLI、失败恢复依据均停止。普通同步可最多三次重算安全区外变化，初次全文接管任何原文字节变化拒绝，来源重新导入不改原工具文件。开放正式 capability 前须通过同一生产文件、真实 CLI、系统密钥链联合链；其他版本/平台、默认/新建/项目目标及跨设备恢复不借此视为完成。三个独立路由使用现有第三方 shadcn/ui 目标选择，跨页与恢复保留 toolId。

I120 实施结果（2026-10-19）：上述限定 Gemini 目标的普通同步、初次全文接管、编辑/禁用和来源重新导入已接通，三个独立页面使用第三方 shadcn/ui 并保留工具归属。完整 Rust 1047 项中 1020 通过、27 条件跳过、0 失败（160.49 秒）；6 项新增普通测试全部通过。精确原生 CLI 的四阶段上下文/预算探测和正式服务/Windows 系统密钥链联合链通过：四次请求核实原文一次、编辑替换、来源替换及禁用移除，4 个测试引用清理后回读不存在。前端构建、13 组浏览器显式 API/关闭替身和 4 组主题/宽度检查通过。首轮全量发现旧契约版本断言 4→5，修正后完整重跑通过，过程记录保留。其他版本/平台、默认/新建/项目目标、真实 Tauri/账号、强杀和跨设备恢复尚未完成或验证，M8/M15/P8/T14 保持未完成。见 [Gemini 原生 Prompt 管理](验证/2026-10-19-Gemini原生Prompt管理.txt)。

I121（Hermes 记忆安全查看，2026-10-19，实施责任：Agent Dock 开发，S13/T14；实施合同，结果另记）：保留 I84/I87 的当前 profile 路径、既有 2 MiB/UTF-8/链接与读取外改校验，不扩大原生版本或可写范围。`hermes_memory_read` 无前端路径/正文输入；Application Service 通过现有 ExportSafetyService 取得凭据锁，读取两份文件，对整批输出执行已登记凭据、账号标识、既定编码及明确认证语法检查，再核对凭据库存/代次和密钥值。任一文件或凭据检查失败，整批不返回正文，不生成操作/明文副本，不改文件；不可用、缺失、待恢复、锁忙和变化使用既有稳定错误。锁不约束应用外密钥链写入；未登记的任意自由秘密不在可检测承诺内。

独立 `/prompts/hermes` 使用真实第三方 shadcn/ui，按需读取两份当前 profile 文件，区分缺失/空文件、加载/失败/重试，显示原始文件哈希。进入其他页面或执行其全局刷新不再隐式读取 Hermes。重新读取先撤下旧正文，失败保持无正文；相同批次重复点击只发一次，离页后的成功/失败及 finally 不更新新页面。普通查看允许离页，不声称后端读取已被取消。生产 `write_supported=false`，移除不可达的编辑入口；原写命令仍保持 `unsupported_version` 门禁。S13 仍须继续完成原生写入、pending、加密恢复和冲突恢复，不能将查看通过计为编辑完成。

I121 实施结果（2026-10-19）：独立 /prompts/hermes、列表/侧栏入口、按需读取、加载/失败/重试及旧回调隔离已接通，复用共享凭据检查覆盖整批正文。15 个隔离子进程场景通过；Hermes 定向 2 通过/1 条件入口忽略（父测试已显式执行 15 次）、共享出口 11 通过；前端构建、8 组浏览器显式 API/事件替身、12 组主题/宽度/状态和 Gemini 13 组共享页面回归通过。本增量未重跑完整 Rust，不借用 I120 全量结果替代当前定向验证；真实 Hermes CLI/Tauri/系统密钥链、跨平台和生产写入恢复链仍未完成或验证，S13/T14 保持未完成。实现和过程记录见 [Hermes 记忆安全查看](验证/2026-10-19-Hermes记忆安全查看.txt)。

### 12.3 Skills 安装与同步

I137 实施合同（2026-10-19，编码前登记，M10/M11）：GitHub 下载必须采用同一目录树中 blob 的不可变 SHA 标识，禁止读取目录树后再按可变分支获取正文。按 GitHub REST “Get a blob” 文档（`https://docs.github.com/en/rest/git/blobs#get-a-blob`）使用 `/repos/{owner}/{repo}/git/blobs/{file_sha}` 和 `application/vnd.github.raw+json`；本轮支持小写 40 位 Git 对象 ID，目录树 SHA 及所选 blob SHA/文件大小必须有效，其他模式、缺项和异常在本地发布前拒绝。分支名称作为一个编码路径段读取树，已安装版本继续记录 tree SHA，保留历史请求哈希、版本和恢复计划格式。不可变对象 ID 的内容绑定依赖 GitHub HTTPS API 契约，不宣称新增本地 Git SHA-1 验签；实际正文仍按既有 SHA-256 清单核验暂存及发布。

初次安装与批量检查/更新共用下载实现，等待响应头和流数据时每 200ms 检查持久化取消/数据库失败；初次安装此前的空检查回调必须接通 Repository，逐文件更新已知总数和下载进度。取消立即释放尚未完成的 HTTP future/stream，不重试 GET；不改变发布前取消裁决及进入原子发布后的禁止中断边界。生产网络固定 `https://api.github.com`、禁止重定向与环境代理；仅私有函数为隔离 HTTP 集成测试接收客户端/根 URL，不暴露 IPC 或用户自定义网络目标。用真实隔离 HTTP、SQLite 和临时文件测试对象固定、失败/上限、等待/流中取消、数据库错误及入口检查；真实 GitHub/TLS、账号、Tauri 和跨平台验证另记。GitHub 独立安装页面随后衔接该管线，不以界面替身证明下载实现。

I136 交付记录：ZIP 安装由弹窗迁至 /skills/install/zip 独立 Hash 路由，使用既有第三方 shadcn/ui。提交原位登记操作/Skill 双 ID，刷新只核对原任务归属和进度，不重复上传；成功清理守卫并 replace 列表重读，响应丢失、读取失败、错误归属、取消/恢复和明确失败分别反馈。发布/提交不提供取消，取消前重读阶段，结果未知保留地址并衔接既有安装恢复；文件/目录草稿、历史/Hash/关闭守卫及导航锁定接通。最终构建、21项浏览器API/关闭替身交互、10项导航检查、18组布局及27项绑定编辑回归通过；后端复用现有真实ZIP发布和恢复实现，本轮未修改或重跑Rust。真实Tauri文件输入/原生关闭及跨平台仍未验证，M10/M16整项不提升。见 [Skill ZIP 安装独立路由](验证/2026-10-19-SkillZIP安装独立路由.txt)。

I136 实施合同（2026-10-19，编码前登记，M10/M16）：本地 ZIP 安装由弹窗迁至 `/skills/install/zip` 独立 Hash 路由，直接复用现有 `skill_install`、归档安全检查、原子目录发布和恢复管线，不扩展 ZIP 或平台兼容范围。选择文件及相对目录仅在页面内存保存，离页/历史/关闭沿用草稿守卫，上传及发布期间禁止离开；禁止原子提交阶段取消。提交前将操作 ID 和 Skill ID 原位 replace 到地址，刷新仅通过 `operation_status` 核对同一 `skill_install`/`skill` 归属，不重新上传或凭状态猜测安装内容。非法/重复/缺失标识、查询失败和归属不符不展示成功、不允许取消未知操作；结果未知保留操作地址并引导现有恢复入口。成功返回列表并重读，未发布的明确失败可显式重新安装，新任务使用新 ID。使用现有第三方 shadcn/ui 和主题令牌，无新增依赖。真实 Tauri 文件输入、原生窗口关闭及跨平台实际发布另行验证。

I139 交付记录（2026-10-19，T6/T7/T8 前端状态边界）：CLI 发现页的手动 `cli_check_update`、全局刷新和组件卸载共享 `cliRequestIDRef`。刷新开始先失效在途 CLI 检查；每次手动检查只在自己的代次仍为最新时更新 `cliPage`、错误和忙碌状态，离页后的迟到结果被丢弃。该实现不开放未核实的 CLI 安装、升级或批量升级，不改变 CLI 来源、版本比较、受管 Codex 安装和 PATH 重复检测合同。`npm run build`、`git diff --check` 通过；未运行 Rust 测试，真实 Tauri/外部 CLI/网络和桌面交互仍待验证。证据见 [CLI 版本请求代次](验证/2026-10-19-CLI版本请求代次.txt)。
I138 交付记录（2026-10-19，R9/P4/R10）：路由工作区的工具切换和全局刷新都登记独立的配置读取代次。`routing_get_config` 返回或旧路由保存完成后，只有仍属于当前代次的结果可以写入 `routingConfig`、`routingTool`、错误和忙碌状态；切换工具会使在途刷新失效，组件卸载也会使所有旧结果失效。该边界只保护前端状态归属，不把浏览器替身或请求顺序检查当作真实桌面并发验收。`npm run build` 通过，证据见 [路由配置请求代次](验证/2026-10-19-路由配置请求代次.txt)。
I137 交付记录（2026-10-19）：GitHub 候选安装已迁至 `/skills/install/github` 独立 Hash 路由，入口固定本地仓库 UUID、HTTPS GitHub 仓库、分支和可选相对目录（搜索结果中的 GitHub 数字仓库标识不直接写入 SQLite UUID 字段）；提交时登记操作/Skill 双 ID，刷新只查询原操作，成功后 replace 回 Skills 列表并重读。页面核对安装结果的来源、仓库 ID、仓库地址、分支、操作/Skill 归属和完成状态；查询失败、错误归属、结果未知及恢复状态均保留原地址，发布/提交阶段不提供取消。后端改为固定 tree/blob 对象下载，禁止代理和重定向，校验 tree/blob SHA、文件模式、路径重复、声明/实际大小和总大小；等待响应头、停滞流和数据库检查点均支持持久取消且不重试 GET。GitHub 隔离 HTTP/SQLite 定向 9 项通过，前端 TypeScript/Vite 构建通过。浏览器 API 替身、真实 GitHub/TLS、Tauri/系统密钥链、原生关闭及跨平台仍未验证，M10/M11/M16 整项不提升。证据见 [GitHub Skill 安装独立路由](验证/2026-10-19-GitHubSkill安装独立路由.txt)。

I135 交付记录：I135 将 Skills 工具绑定新增/编辑迁至 /skills/:skillID/bindings/new、/skills/:skillID/bindings/edit?toolId=…&targetPath=… 独立 Hash 路由，精确读取 Skill 与绑定，编辑身份固定（含 revision=0 与原路径空格），保存仅更新绑定及 pending 同步状态。接通原请求 ID 重试、失败草稿、重载/返回/历史/关闭守卫、提交锁定及保存后列表重读；使用现有第三方 shadcn/ui。后端可选 expectedBindingExists 在同事务区分新增/编辑，避免 revision=0 并发覆盖或编辑缺失绑定时误新增，缺省不改变旧 JSON 哈希/收据和 upsert；保留 revision CAS、全局占用检查及事务回滚。5项新增真实SQLite测试、7项定向测试及完整 Rust 1086通过/34条件跳过/0失败，最终构建、27项编辑交互、18组布局、26项Prompt与12项Skills同步页面替身回归通过。真实Tauri/关闭/账号/密钥链及其他平台仍未验证，M12/M16整项不提升。见 [Skills 绑定独立编辑路由](验证/2026-10-19-Skills绑定独立编辑路由.txt)。

I135 实施合同（2026-10-19，编码前登记，M12/M16）：Skill 绑定新增与编辑使用 `/skills/:skillID/bindings/new`、`/skills/:skillID/bindings/edit?toolId=…&targetPath=…` 独立 Hash 路由。通过现有 `skill_get` 精确读取资源及绑定，不依赖列表分页；编辑必须提供唯一、合法的工具与目标路径选择，绑定不存在时不得回退新增。复用第三方 shadcn/ui、既有 `skill_set_enabled` 和事务收据；保留资源版本、独立绑定版本，编辑身份固定（包括 revision=0），失败保留草稿和原请求，同一请求原 ID 重试，改变请求换 ID；保存时全部控件锁定，重载/返回/历史/关闭复用现有守卫，成功清守卫并 replace 列表重读。原生发布仍走独立工具同步，绑定保存仅将同步状态置 pending。

为消除新增/编辑在 revision=0 时的歧义，`SkillBindingWriteRequest` 增加可选 `expectedBindingExists`：独立新增传 false 且 expectedRevision=0，编辑传 true，缺省仍保持旧 upsert 行为。Rust 对 None 不序列化，以保留旧请求哈希/收据；Repository 先重放原收据，再在同一事务按存在性和绑定 revision 核对。新增时已存在（包括 revision=0）或编辑时缺失均 Conflict，不修改状态、不留新收据；全局目标占用检查仍保留。存在性不能替代 revision CAS，也不表示新协议能修复旧调用者的 upsert 意图。非法/nil/缺失资源、错误选择/归属/加载失败/迟到回调明确处理；相对路径规则不扩展既有原生兼容范围。真实 SQLite 重开、原 ID 重放、旧 JSON/哈希兼容和并发存在性回归随实现补齐，实际结果另记交付记录。

I126 实施合同（2026-10-19，生产实现前登记）：扩展 Windows / Codex 0.162.1 / 显式绝对 `CODEX_HOME` 下既有根目录的 `skills/agent-dock-<skill UUID>`。官方精确版本源码仍加载该兼容用户目录；隔离 CLI 已验证目录发现、显式 `$Skill名称` 正文加载、更新、名称/路径禁用与移除。沿用 I124/I125 的文件格式、预算、加密 bundle、修订审查、受管文件与原 ID 恢复，不更改旧 Claude/Gemini journal。Codex 恢复点使用实际 codex 前缀；生产入口和发布前核实 Win32 Known Folder 的共享 `.agents/skills` 同名项，该目录不能用 USERPROFILE 重定向。用户 TOML 明确禁用目标名称/文档路径或关闭 Skills 指令时，启用先停止，禁用与回滚仍允许；不修改原生设置。默认/项目目录、其他版本/平台、命名空间与插件组合、完整共享目录兼容和跨设备原生恢复继续待核实。交付结果另记验收记录。

I125 实施合同（2026-10-19，先于生产实现确定）：扩展 Windows / Gemini CLI 0.64.0 / 显式绝对 `GEMINI_CLI_HOME`，仅写既有 `.gemini` 根下的 `skills/agent-dock-<skill UUID>`。隔离官方 CLI 在 Node 22.21.1 下已验证发现、activate_skill 正文加载、更新及禁用；本机 Node 24.19.0 激活后退出触发 libuv 断言，失败现场保留，不声明该运行时已验证。沿用 I124 的文件格式/预算、源与目标修订审查、双加密 bundle、受管清单、原 ID 继续/回滚和单文件发布边界，不另建同步状态机；恢复点身份使用实际工具前缀，旧 Claude v1 journal 身份不变。启用发布前拒绝用户 `.agents/skills` 同名项和用户 settings.json 的显式 Skills 禁用；不修改原生权限、管理员/项目设置，也不承诺覆盖更高优先级项目或扩展资源。禁用和回滚仍可清理自身受管内容。其他平台、版本、默认/项目目标及跨设备原生恢复继续关闭；交付结果以验收记录为准。

I124 实施合同（2026-10-19，交付状态另见验收记录）：首个原生同步范围限定 Windows / Claude Code 2.1.220 / 显式绝对 `CLAUDE_CONFIG_DIR`。隔离 CLI 已证明 `skills/<目录>/SKILL.md` 的发现和 Skill 工具正文加载。每个绑定使用 `skills/agent-dock-<skill UUID>`，不接受任意目标路径；SKILL.md 只开放必填 name/description 的单行 YAML 子集，非 ASCII 文件名、未知 frontmatter 字段、多行/引用/标签等先拒绝，正文及附属文件按原字节发布。I125 另行开放 Gemini 固定子范围；其他工具、平台、版本与默认/项目目录仍关闭。

同步审查绑定资源修订、绑定修订、源清单、目标清单及 CLI 选用；首次不接管任何同名既有文件，之后只增改删上一已提交清单中的受管文件，外部编辑冲突停止，未知文件保留。复用安全源句柄采集、凭据内容门禁及临时文件/fsync/单文件原子发布。源和旧受管内容分别拼接为不超过 64 MiB 的密文 bundle（单文件 8 MiB、每边最多 10000 文件），manifest 只存路径、大小和哈希。密钥引用先写入版本化 `operations.cursor_json`，密文封存后写系统密钥链并回读，原子发布且解密验证后登记 `backup_records`；首次原始空状态也加密记录。Skills 同步恢复点由操作身份固定保护，不随普通清理删除；跨设备只同步 Skill 源，不迁移这些本机密钥链恢复点。

多文件发布前持久化 publication_started，之后即使单文件发布或 SQL 提交失败也保留 journal 与加密依据；继续使用原 ID 与固化 bundle，回滚逐文件恢复 before 清单；回滚意图一旦登记不能转回正向。准备期可取消，单文件发布至数据库终态期间不可取消。跨进程以规范化配置根 anchor 锁和目标文件锁协调；不协作写入者仍可能在哈希复核后竞写，不能宣称目录整体原子性。文件/目录形状转换、同名原生 Skill 名称等未核实组合拒绝，不静默删除未知内容。合同先于发布实现确定；不得将探测或预览视为 M12 整项完成。

实体文件保存于：

```text
config/skills/{skill_id}/
```

`skill_repos` 保存仓库地址、分支和启用状态，`skills` 保存仓库子目录、安装版本、内容哈希和安装路径，`skill_bindings` 保存每个工具或项目目标的启用及同步状态。

Windows 使用增量复制，比较文件哈希后只复制变化文件，默认纯复制，不创建符号链接；其他平台只有契约声明允许时才使用符号链接。搜索来源与安装来源分开登记，skills.sh 结果未能核实实际下载源和版本时只显示搜索结果，不安装。

安装流程：下载到已登记的临时位置 → 解压前逐条校验路径及链接目标不越过暂存根目录 → 解压并校验 Skill 结构 → 计算清单与哈希 → 在目标文件系统内准备发布 → 发布实体 → 提交数据库元数据。不能先解压越界路径再靠结构校验补救；跨文件系统移动不承诺原子性，须在目标文件系统重新暂存。

本地 ZIP 安装边界（I21）：由用户通过文件选择器选择文件，以受限 Base64 IPC 上传，前端不提交任意本机路径。压缩包不超过 16 MiB，只支持未加密、单卷、非 ZIP64 的 Stored／Deflate 标准 ZIP，不支持自解压包、重叠条目和额外尾部内容；条目（含目录）最多 10,000，单文件解压后不超过 8 MiB，全部文件总计不超过 64 MiB。所有条目先完整检查，再读取解压内容并核对 CRC；拒绝链接和特殊文件、绝对／越界／反斜杠路径、Windows 设备名、冒号、尾部点或空格、大小写重名及文件目录冲突。原始目录条目数须与解析器去重后的条目数一致，防止同名条目被库静默折叠。ZIP 条目接受解码后的 UTF-8 相对路径（单片段最多 240 字节、整路径最多 512 字节、深度最多 32），路径冲突键按 Unicode NFC 规范化后再转小写，拒绝大小写或规范等价别名，但保留原始路径用于安装；该规则不证明所有目标文件系统的名称语义均已验证。根目录有 `SKILL.md` 时优先选择根，否则仅有一个候选时自动选择；多候选要求显式填写相对根目录。

本地上传不落盘原始压缩包，在内存中核对 SHA-256；操作登记只保存来源哈希和相对根目录，不保存 Base64、文件名或本机路径。校验后的文件进入 `config/skills/.agent-dock-install-{operation_id}` 暂存、扫描并发布。ZIP 的 `repository_id`、`repository_path` 为 NULL，`source_url` 使用 `urn:sha256:{archive_hash}`，安装版本为与实体扫描一致的清单哈希（路径含 Skill ID）；没有远程版本源时不参与 GitHub 更新。`operations` 记录校验／暂存各阶段的条目进度，在条目之间检查取消；进入发布阶段后通过事务关闭取消。发布后同步或数据库提交失败保留恢复状态和目标、来源、内容哈希依据；发布前失败不创建最终目录。同一 Skill 的进行中／待恢复安装阻止另一安装开始；发布前再次检查目标未被占用。实例锁只协调 Agent Dock，无法排除不参与锁协作的外部目录创建／替换竞态，不把重复检查描述为跨进程无竞态发布。原始包丢失或退出中断不自动重新上传、不伪造恢复完成。单 Skill 安装现有启动分类、目标／暂存核验、显式完成或放弃、同操作重试及恢复 UI；GitHub 批量更新有独立恢复游标、哈希状态核验和原操作重试，未登记计划的暂存残留保留现场。ZIP 条目支持解码后的 UTF-8 相对路径，通过 NFC 规范化后转小写检测大小写和规范等价冲突，并将 Unix 执行位元数据传入暂存发布阶段；目标文件系统名称语义、跨平台执行权限和发布仍需验证，M10 仍未完成。

GitHub 批量更新使用 app 级 `skill_install` operation 和版本化 `cursor_json`。开始时保存请求哈希与完整目标列表；逐项下载并暂存后，在替换目录前持久化来源、期望 revision、更新前内容哈希、目标版本、扫描后由排序相对路径／大小／SHA-256 计算的清单哈希及发布阶段。恢复时重新扫描固定目录并比对清单哈希，未保存任意绝对路径或文件正文。旧目录使用由 operation／Skill UUID 构造的 `.agent-dock-backup-{operation_id}-{skill_id}`，新目录使用本次 operation 的固定暂存目录。SQLite 在一个事务内提交 Skill 元数据、该项结果、进度和游标检查点；失败项保留在逐项结果中，完成项重试时跳过。

批量检查和更新接受每批 1～100 个显式选择的 Skill 与期望 revision。页面从当前已加载候选中选择，显示目标数、持久化操作进度、逐项版本和失败码，不能把当前分页当作全部安装项。取消在下载文件、暂存条目及 Skill 之间检查；单次网络读取允许等待原有超时。进入目录发布前，通过同一 SQLite 事务核对 `cancel_requested=0` 并关闭取消资格；已登记发布计划的恢复也保持不可取消，先完成该项或进入恢复状态。取消获胜时保留既有结果，对未发布项返回 `status=cancelled`，持久化完整逐项结果且父操作进入 `cancelled`；已完成全部项后的迟到取消保留 `completed`。`progress_current` 只统计实际处理项，取消项不补造进度；同操作 ID 重放返回原结果，取消不会回滚先前已提交的更新。未发布暂存清理失败保留现场并进入 `recovery_required`。

启动时将未终结的 app 级批量更新归类为 `recovery_required`，恢复页显示已提交的逐项结果并提供原操作 ID 重试。按项核验目标、暂存和旧版本备份的目录类型、完整清单哈希。目标为新版本且旧备份匹配时可补交该项元数据；目标缺失、旧备份匹配且新暂存完整时可继续发布；目标仍为旧版本且新暂存完整时可继续替换。目标、备份或暂存的组合不符合以上状态、内容不匹配或出现额外实体时停止并保留现场。恢复沿用原 batch operation ID 和 request hash，已经同事务确认的项不重复提交；最后按原目标顺序返回逐项结果。暂存前异常中断且缺少更新计划时不删除残留目录，需要保留现场并人工核验后再重试。恢复流程不自动回滚目录；批次形成完成或取消终态后，旧版本备份按登记哈希核验后清理，失败保留现场并提供独立清理重试入口。外部非协作进程仍可能在两次检查之间改写文件，目录操作前再次核对，不能排除该竞态。

工具同步按清单处理新增、修改和已移除的受管文件，不删除未知文件。默认使用逐文件临时目录、哈希校验和原子改名；仅在目标实际内容校验通过后更新 `last_synced_hash` 和 `synced` 状态。复制中断、链接不可用、实体发布后数据库失败均报告实际状态并提供恢复，不把部分复制显示为同步成功；不支持安全原子目录替换的目标保持只读。

Skills 安装恢复补充（I22，适用于 §12.3）：在创建暂存目录前，将版本化安装计划保存到原 `operations.cursor_json`，含计划结果（来源、仓库／分支、实际子目录、安装版本、Skill ID、文件数、清单哈希）及逐文件相对路径、大小和 SHA-256，不保存正文或 Base64。启动后只将未终结的单 Skill 安装归类为 `recovery_required`，不自动发布或删除文件；批量更新使用上一段规定的独立 app 级游标与恢复分类，不混入单 Skill 安装入口。所有计划路径由 operation／Skill UUID 在固定目录重新构造，不采用数据库中的任意绝对路径。

恢复列表逐项核对文件类型、链接／重解析点、实际文件和目录与清单的关系：目标完整匹配则可补交元数据；目标不存在而暂存完整匹配则可继续发布；目标不存在而暂存仅含未变更的清单子集则只允许明确确认后放弃并清理暂存；额外文件、额外目录、哈希变化或双实体冲突均保留现场。旧记录缺少计划时不猜测版本或清单，只在目标与暂存均不存在时允许结束未发布操作。恢复动作使用独立 operation ID 与请求哈希，和原安装记录关联；同一恢复动作可重试，元数据、原安装结果和恢复动作结果在同一 SQLite 事务提交。恢复过程中仍无法排除不参与实例锁的外部文件改写竞态，目录清理前再次核对，冲突停止。

### 12.4 项目快照

I381 实施结果（2026-11-10，Windows隔离子范围）：准备ID/有界租约、排队取消、新取消入口及同事务持久边界已接通正式命令和类型API；原投影/扫描沿同一运行令牌。新增4项实际文件/SQLite/ADBK/内存凭据测试通过，扩大默认并发518通过/0失败/6忽略（含大目录专项，473.95秒）。生产检查、最终前端构建、格式及差异检查通过；正式组件独立Chrome首次流程11项、续交流程8项IPC替身交互通过。首轮E0277测试编译失败及修正留证；所有任务终态。只局部替代I380登记前界面取消入口限制，真实Tauri/CLI/密钥链/跨平台等仍未验证；I378间歇失败根因保持待定位，整项和外部门禁保持。见[首次项目准备取消](验证/2026-11-10-首次项目准备取消.txt)。

I381 首次准备取消合同（2026-11-10，P13/P14/M12/T14）：project_native_preview/apply新增可选IPC参数preparationId（UUID v4），省略时后端生成；项目申请和完整意图摘要不变，不将瞬态ID写入SQLite或工具文件。Application运行注册表至多8个活动调用，按operationId互斥、按preparationId精确取消；前端预检和首次发布每次分配新ID，调用方不得复用旧调用ID；注册表只检查活动ID冲突，不作为历史ID存储。租约在等待路由控制锁/后台任务前登记，移入实际阻塞任务直至返回/失败才释放；等待控制锁可由令牌取消。组合和扫描复用I380传递的同一令牌。主窗口新增project_native_cancel_preparation(preparationId)，返回准备ID、原操作ID、项目ID及source=preparation/operation，仅表示请求已登记，不代表预检/发布成功或取消已完成。

取消预检只影响该次运行令牌，不修改可能同ID存在的历史操作。取消首次发布时，在同一SQLite事务检查原项目pending：无操作行才取消运行令牌；存在合法本项目pending且仍可取消时登记持久标记；归属冲突、已进入不可取消阶段或终态明确失败，不能通过令牌绕过。无操作行判断后可能并发登记意图，此时令牌仍由既有检查阻止发布，可能留下可重新确认/回滚的pending；只有source=operation表示持久取消禁止正向续交。实际取消结果以原调用/持久状态为准。未登记/已释放的准备ID返回NotFound，不伪造成功或创建操作行。取消入口用独立短后台调用，避免被一般工作队列耗尽阻塞；注册表不保存正文/凭据。界面在预检/首次准备显示入口，校验取消回执三重归属并丢弃旧准备ID的迟到响应；原调用返回前保持关闭/重试保护，取消失败可重试。沿I380原子发布后的不可取消联合提交和恢复权限；真实外部资格不扩大。验收须含租约释放/并发互斥、旧ID隔离、无pending及有pending两种取消、归属/不可取消拒绝、实际文件零发布和界面初次预检/首次发布流程，结果另记。

I380 实施结果（2026-11-10，Windows隔离子范围）：§20.2补充决议中的核验取消权限、准备检查传播、失败/启动关闭及界面持续轮询已接通。新增6项真实文件/SQLite/ADBK与内存凭据测试通过，扩大默认并发514通过/0失败/6忽略（含大目录专项，458.42秒）；生产检查、前端构建、格式和差异检查通过。独立Chrome正式组件8项IPC替身交互通过，不能视为真实Tauri或CLI验收。首轮3通过/1失败暴露权限缺口及第二次LLVM内存不足均留证，后续单独编译与全部验证有成功终态。首次意图登记前的界面取消、I378三项间歇失败根因和外部环境验收仍未完成或未验证，整项及门禁保持。见[项目准备与 Skills 扫描取消](验证/2026-11-10-项目准备与Skills扫描取消.txt)。

I380 项目准备扫描取消合同（2026-11-10，P13/P14/M12/T14）：预检及首次发布准备使用调用方令牌，中断续交的只读核验另逐步读取原操作持久取消标记；令牌与持久标记任一命中返回稳定 Cancelled，原文件、既有暂存、加密恢复点及原意图保留。源 Skill 捕获、原生目标与精确暂存扫描、逐文件组合均传递同一检查，不在组合内部另建令牌丢失调用方取消。目录缺失、空目录和最终返回也检查；文件读取前后检查，不承诺强制中止正在进行的系统调用或单个至多8MiB文件读取。持久检查只读取原项目操作取消元数据，不反复解码完整意图，不持锁嵌套事务；最终续交授权仍由原事务核验。进入原子发布后的联合提交继续使用独立不可取消上下文，收据重放保持。验收包括扫描途中取消/取消错误传播、精确暂存保留、恢复中实际通用取消API登记后零发布，以及原操作重开回滚。首次预检/首次发布在完整意图登记前没有可供界面取消的持久操作，本增量不宣称补齐该产品入口；真实CLI、系统密钥链和跨平台资格不扩大，结果另记。

I379 验证增量（2026-11-10，Windows隔离子范围）：按§20.2约定补齐发布注入实际命中、恢复点边界/错误码和业务目录实际计数诊断，不修改生产预算或发布行为。默认并发同组285通过/0失败/4忽略（跳过大目录）；同一程序完整组合286通过/0失败/4忽略，含大目录专项。I378三项原间歇失败本次未复现，原因仍未定位，新增失败诊断尚未在失败中触发；不能由重跑通过关闭待决。格式/差异检查通过，整项及外部门禁保持。见[项目 Skills 并发失败诊断](验证/2026-11-10-项目Skills并发失败诊断.txt)。

I378 实施结果（2026-11-10，Windows隔离子范围）：普通与带暂存资格的扫描复用同一Platform核心，Application在扫描前提供原操作和冻结目标描述，精确暂存核验后不占业务清单/预算；未知、损坏或重复身份不获豁免。新增4项Platform边界和1项实际40MiB业务/40MiB暂存SQL中断重开续交，最终同一程序4线程复核285通过/0失败/4忽略（大目录专项在前两轮通过，未重复执行）；生产检查、格式和差异检查通过。默认并发第二轮283通过/3失败/4忽略，三项独立复现通过但原因未定位，仍为未完成，见§20.2，不把受控并发当作默认并发稳定性已解决。仅局部替代自有暂存重复计入预算的限制，真实CLI/系统密钥链/Tauri/跨平台及全部77项整项状态保持。合同、失败与原日志见[项目 Skills 暂存扫描预算](验证/2026-11-10-项目Skills暂存扫描预算.txt)。

I378 项目 Skill 暂存扫描预算合同（2026-11-10，P13/P14/M12/T14）：续交重组的目标扫描先核验本操作精确暂存身份，再计算业务预算。输入仅为后端已核实的Skill根、原操作UUID v4及当前冻结来源的目标文件描述；Platform复用FilePublishPlan推导精确暂存名并逐一核对普通文件类型、大小和真实正文摘要，不按文件名前缀忽略。只有完全匹配者不进入业务清单、正文集合、10000文件/64MiB/20000条目预算；暂存资格至多来自10000目标文件、总量64MiB，每个条目仅扫描一次，暂存正文逐个释放，不累计到返回值。业务文件的512字节相对路径预算保持，精确暂存路径因私有文件名可能更长，不把它作为业务路径校验；目标仍须满足原路径规则。其他操作、未知名称和非匹配内容不能获得预算豁免；链接、目录冒充、同身份描述冲突、超预算输入失败关闭，原目标和pending保留。首次普通扫描及生产目标授权仍无暂存资格，不改变其预算或将暂存投影为目标；恢复继续先核对完整冻结意图、锁及密文，发布前哈希复核保持。验收须覆盖10000文件、64MiB边界、长父目录暂存、外来/损坏暂存以及实际超预算目录SQL失败重开续交，不能仅凭小目录测试提升资格。沿I124～I126既有Windows显式根，不扩大默认目录/工具/跨平台权限，结果另记。

I377 实施结果（2026-11-10，Windows本机子范围）：既有ToolRestorePointPlan校验已按下述合同区分严格Skill相对路径预算与普通配置160字节上限，完整逻辑身份及加密绑定不变。新增1项Domain边界和3项最大512字节路径生命周期测试，实际目标/暂存超过MAX_PATH，覆盖首写点解密/复用、更新禁用再启用、SQL失败重开原ID续交及删除回滚缺钥/坏密文/准备中断。相关266通过、0失败、1忽略、1429过滤；生产Rust、格式及差异检查通过。仅Windows隔离真实文件/SQLite/ADBK/内存凭据，真实CLI/账号、系统密钥链、Tauri/WebView及跨平台未验证，其余门禁保持；失败及最终日志见[项目 Skills 长路径恢复点](验证/2026-11-10-项目Skills长路径恢复点.txt)，全部77项整项状态保持。

I377 项目 Skill 长路径恢复点合同（2026-11-10，P13/P14/M12/T14）：恢复点的 `tool.skill.<规范非空UUID>.<relative_path>` 使用项目/原生清单已有的ASCII安全相对路径预算（512字节、最多32段、单段240字符），不再套用普通配置ID的160字节总长限制。Skill命名空间须完整校验，非法UUID/空或危险路径不能退回普通配置分支；普通工具配置ID仍限160字节。完整逻辑ID保留原文，数据库索引、首写点查找/复用、密钥引用与ADBK信封身份不重命名，密文文件名仍仅为固定UUID。首次发布、修改、禁用/再启用、原ID续交和删除回滚均须实际使用相同逻辑身份，验证目标/暂存超MAX_PATH、最大512字节相对路径及损坏/缺钥拒绝；不绕过哈希、锁、私有暂存、fsync、原子发布和来源核验。沿I124～I126已有Windows显式根和I37原生长路径范围，非ASCII/大小写敏感目录、未知工具、默认目录及跨平台资格保持，不以Domain测试代替实际文件/SQLite生命周期。仅替代I375/I376中超过160字节逻辑ID备份的限定未完成范围，测试结果另记。

I376 实施结果（2026-11-09，Windows本机子范围）：按本节合同完成删除Skill的ADBK原文回滚、缺失目录恢复、精确存在状态、整组准备后清理新增文件及原ID重开恢复；冻结意图读取不再截断为9个文件。新增5项测试覆盖11组场景，相关262通过、0失败、1忽略、1429过滤；生产Rust检查、格式及差异检查通过。证据来自隔离真实文件/SQLite/内存凭据，不等同于真实CLI/系统密钥链/Tauri/跨平台，Unix执行位及其余门禁保留；原始失败、合同与日志见[项目 Skills 删除回滚](验证/2026-11-09-项目Skills删除回滚.txt)，全部77项整项状态保持。

I376 项目 Skill 删除回滚合同（2026-11-09，P13/P14/M12/T14）：待完成项目回滚继续复用tool_rollback_pending入口，只接受原操作ID与明确确认。Repository同事务核对原发布意图、镜像游标、来源摘要和全部pending文件，向Application提供逐文件after_exists和已核实逻辑身份，不重新读取当前项目资源生成恢复正文；旧无原生意图pending维持普通文件语义。实际before状态可跳过，其他目标必须匹配精确after存在状态/哈希；原先非空的删除目标被外部创建为空文件时拒绝，真实空文件恢复仍按存在状态判断。原文件从本操作ADBK回滚点解密并绑定原路径/摘要/工具/逻辑身份，只有有效Skill可重建缺失父目录并重新验证锁。整组恢复原文全部准备成功后，才移除本次新增文件并逐个原子恢复原文件；发布前复核锁和原哈希。任何错误保留pending/密文/已核验暂存及永久回滚方向，重开可续回滚，不能改回正向发布；SQL完成失败不清除恢复依据，完成重放不碰外部后续编辑。意图读取采用既有10004文件预算加一检查，不再截断为9行。当前项目写入资格限原有Windows显式Skills，Unix执行位及其他平台、默认目录、非ASCII、目录形状转换与跨设备流程不由本轮开放；空目录允许留存，不递归清理。结果单独留证。

I375 实施结果（2026-11-09，Windows本机子范围）：按本节合同接通缺失Skills根/嵌套父目录的零副作用计划与锁、首次发布、禁用不重建、目录整体清理后的原ID重开续交。嵌套文件禁用暴露的恢复点逻辑ID冲突已按§20.2严格Skill分支修复；新增8项测试包含于相关257通过、0失败、1忽略、1429过滤，生产检查、最终格式及差异检查通过。证据为隔离真实文件/SQLite/内存凭据，唯一忽略为显式系统密钥链测试，不能据此提升真实CLI/密钥链/Tauri/跨平台资格。仅替代I374父目录整体缺失的本合同子范围，其余限制保持；失败事实和样例见[项目 Skills 缺失目录发布与恢复](验证/2026-11-09-项目Skills缺失目录发布与恢复.txt)，全部77项整项状态不提升。

I375 项目 Skills 缺失目录合同（2026-11-09，P13/P14/M12/T14）：在原有已授权显式根和普通受管文件范围内，预览、路径规范化、取得锁和意图登记允许Skill根及嵌套父目录不存在，以最近真实祖先加缺失分量确定稳定身份，不创建工具目录。只有确认发布并登记pending后，才沿既有目录原语创建父目录，再核对全部已有祖先、锁及原哈希；普通FilePublishPlan准备阶段不创建目录。目录在暂存后被清理时，原ID续交须重新核验来源、恢复点与完整文件集，再重建目录/暂存；禁用目标已不存在时不重建目录。失败可保留空目录，未知外部文件、链接、设备名、别名和无法核验状态继续停止，不自动递归清理。Windows缺失目录分量限ASCII，其他平台、大小写敏感目录及真实CLI/密钥链联合资格不扩大。嵌套文件的禁用同样先登记并验证加密恢复点，Skill逻辑ID仅通过精确工具/规范非空UUID/安全ASCII相对路径分支接受斜线，总长仍限160字节。该合同仅替代I374“父目录整体缺失”的限定未完成范围，结果单独留证。

I374 实施结果（2026-11-09，Windows本机子范围）：独立 Skill 归属、禁用/重复禁用/源删减/再启用、Windows 规范身份、历史恢复点核验、缺失和空文件续交已接通真实文件与 SQLite 联合链。7项新增生命周期回归、授权边界和全部相关项目回归共161通过、0失败、0忽略，生产检查、格式与77项追踪通过；证据为隔离文件、数据库和内存凭据，不是外部CLI/系统密钥链验收。I343/I344旧局部原语测试不能替代本轮完整链，发现的缺口和中间失败见[项目 Skills 禁用与恢复](验证/2026-11-09-项目Skills禁用与恢复.txt)。目录整体缺失、大小写敏感目录、旧索引迁移、超预算含暂存目录、真实CLI/Tauri/跨平台等仍保持未完成或未验证，不提升整项状态。

I374 项目 Skills 禁用与恢复合同（2026-11-09，P13/P14/M12/T14）：沿已有固定显式目录和受管普通文件范围，独立返回每个 Skill 的归属清单，与文件计划一起在完成前重组核验；空目录、重复禁用和多个 Skill 不再依赖某个文件承载收据。禁用保留最后核实的源摘要，清单为空；启用源删减只删除旧清单内且当前原哈希一致的文件。原归属与文件快照共同确认的禁用文件已缺失时，使用显式不存在状态，不伪造原字节或恢复点。首次生成的文件在完成/续交重扫时，仅允许冻结输入确认原先不存在且真实清单项（路径、大小、摘要、执行位）与本次目标完全一致；原先存在且无归属的文件即使正文相同仍拒绝接管。预检后出现完整目标集外的新文件必须停止。

再启用不覆盖同逻辑路径的历史首写恢复点：索引须唯一、已核验、路径/版本一致，Application 必须读取密文并核对哈希、大小、密钥和目标身份；损坏或缺钥在登记/发布前拒绝。续交同样核验全部历史首写点，当前回滚原文只来自本次回滚点或计划明确的不存在状态，不把历史首写正文当作本次原文。删除已完成时不二次删除；原ID重开续交及完成收据重放沿原状态机。当前父目录缺失仍可能被规范化前置门禁拒绝，本轮不以发布阶段创建父目录原语宣称完整生产创建能力。实际验证与未覆盖范围另记，不提升真实 CLI、系统密钥链、跨平台或全部需求资格。

I304 项目原生首次发布与主窗口入口合同（2026-10-27，P6/P7/P13/P14/M3/M4/M8/M15/T14，编码前登记）：原生预检接收完整 ProjectApplyRequest（非 preview_only，明确确认），只读准备有效快照、真实来源、当前生产 CLI/契约路径及完整文件字节，在凭据锁与按规范路径排序的全部目标锁下组合；不创建操作、恢复点或暂存。返回原请求对应的完整持久意图 SHA256、现有项目差异及逐文件逻辑身份/前后哈希/CLI身份/是否变化，不返回正文、凭据引用或物理路径。首次发布接收原完整请求与该意图摘要，重新准备并要求完整意图一致，不重算已确认意图；同ID完成重放同时核对原请求和意图摘要，已有待完成操作明确返回 recovery_required，不能作为首次执行继续。生产授权复用I303并持有同工具唯一CLI租约，凭据锁、备份锁、全部目标锁覆盖登记、真实ADBK首写/操作回滚点、全部私有暂存/fsync、整组前置哈希复核、逐文件原子发布及I302联合提交。发布前失败目标不变；任何登记后失败保留原操作/密文/暂存，部分发布或COMMIT失败可明确续交或回滚。发布阶段不可强行取消；预备阶段仅在已实现的取消检查点停止，不提供虚假取消成功。新入口仅主窗口可调用，并持有现有路由控制门禁直到实际阻塞任务结束；中断恢复只接受原ID与明确确认，不接受替换路径或正文。原内部绑定API保持兼容，界面明确区分内部绑定和原生发布。验收覆盖零写入预检、摘要/来源/凭据/外改冲突、完整多文件发布、首写点复用、原ID重放与变更请求拒绝、私有暂存失败、部分发布/SQLite失败及重开续交/回滚；真实桌面、CLI、密钥链及跨平台未验证不得提升整项状态。

I304 实施结果（2026-10-27，局部）：已按本合同接通 `ProjectProjectionService::preview_publication`、`publish`、`resume` 与 `pending`，授权解析复用 I303 的同工具唯一 CLI 租约、显式 Windows 资源目录和完整目标身份；预检在凭据锁与排序目标锁下冻结 ProjectApplyRequest 来源，调用既有安全组合并仅返回 SHA256/脱敏文件视图。发布重新准备并核对完整意图，登记 I300 操作后为变化文件建立真实 ADBK 首写点及操作回滚点，全部文件暂存/fsync/复核后逐项原子发布，最后复用 I302 联合事务；无变化文件实际读回并登记 published。完成重放、请求/意图冲突、外部文件/来源/凭据变化、取消和损坏/未验证恢复点均按合同拒绝或保留现场；SQLite/COMMIT 失败保留 pending、恢复点和暂存，真实重开续交/回滚已验证。

主窗口新增四个 native 命令及类型化前端 API，项目页提供零写入预检、确认、失败原 ID 重试、最新 pending 续交和二次确认回滚；执行期关闭保护及阶段状态展示沿用真实操作查询。最终 project_snapshot 144 项通过，I304 安全专项9项通过，配置恢复32项通过，Rust检查和前端构建通过；浏览器使用真实新组件/完整 Workspace 与隔离 API/窗口事件替身验证重复请求、取消、恢复方向、错误反馈和 390/1100 px 深浅主题布局。专项与回归有重叠，不相加。

已完成但未验证：真实 Tauri/WebView、生产 CLI/用户目录、系统密钥链、跨进程非协作竞争及 macOS/Linux；原始输出和浏览器 JSON 见[项目原生首次发布与恢复入口](验证/2026-10-27-项目原生首次发布与恢复入口.txt)。未完成/待决：Skills 目录、路由/聚合、历史未记录模型、默认资源目录、跨设备凭据恢复和真实外部联合验收保持门禁；P6/P7/P13/P14/M3/M4/M8/M15/T14 及全部77项整项状态不提升。

I305 Skills 原生同级文件边界修复（2026-10-27，M12/T14，局部）：`native_skills::verify_unique_name` 现在先核实同级条目类型，普通文件不再被误当作目录；仍拒绝符号链接、Windows 重解析点，并只对同级目录读取 `SKILL.md` 做同名检查。新增隔离同步回归覆盖普通文件保留和受管 Skill 发布；项目 Skills 原生目录联合发布仍由 I304 门禁保持关闭。

I306 Skills 执行权限闭环（2026-10-27，M12/T14，局部）：`native_skills::capture` 保留源/目标文件的执行位，Skills 同步变更比较同时核对正文摘要和执行位；发布后按冻结描述恢复 Unix `0700/0600` 权限，正文摘要相同但权限变化的重试只修正权限，不重写正文。新增 Unix 条件专项覆盖新增、权限变化与重试，Windows 定向同步 15 项通过、3 项忽略，完整 Rust 回归 1426 项通过、39 项忽略。当前 Windows 环境未执行 Unix 专项；真实工具、系统密钥链、项目 Skills 目录联合发布和非 Windows 运行仍未验证，不解除 M12/T14 门禁。

I303 实施结果（2026-10-27，局部）：新增后端原操作续交，解密并核对实际ADBK首写/操作回滚点，重建原文后在同一凭据锁内重组；当前契约路径、CLI身份/受管租约、全部目标锁与来源/正文摘要必须相符。专用事务授权恢复，实际已为after的文件不重写，其他文件全部准备后逐个原子发布，最终复用I302联合提交；恢复方向在首次回滚前同事务永久保存，旧操作或回滚中断不能逆向续交。恢复点索引另核对固定密文路径/信封版本；联合提交按目标身份匹配重组结果，不依赖多工具数组顺序；完成重放只校验持久收据，不碰已变化的原生路径/来源/密钥链。项目相关134项通过；补齐最后1项事务失败用例及预算场景后，最终续交专项10通过，配置恢复32通过，CLI选用16通过/1忽略；Rust检查通过（87条未接生产入口等dead_code警告），定向格式/差异与77编号核对通过。证据来自Windows隔离文件/SQLite重开/内存凭据，不代表真实CLI、系统密钥链、Tauri/多进程或跨平台联合。未接生产项目首次全组发布、IPC及恢复界面，Skills目录、历史正文与跨设备重关联仍待实现或待核实；不提升整项验收。见[项目原生中断续交](验证/2026-10-27-项目原生中断续交.txt)。

I303 项目原生中断续交合同（2026-10-27，P6/P7/P13/P14/M3/M4/M8/M15/T14，编码前登记）：恢复输入仅原操作 UUID v4、明确确认与取消令牌，不接受前端正文、路径、归属或新计划。后端按当前编译契约解析全部生产目标，同工具仅解析并持有一份 CLI 身份/租约，核对原精确版本、选用 revision 和目标路径；保持既有平台及显式目录门禁。凭据锁、备份锁、按规范路径排序的全部目标锁下重读 I300 意图，逐文件核实当前字节只能为原 before/after；变化文件从已封存且索引完全匹配的 ADBK 操作回滚点解密原文，核对路径、存在状态、原哈希及累计64MiB预算，未变化文件使用经哈希核实的当前正文。沿用 I301 在同一凭据锁内重新组合并要求完整计划及所有目标哈希与原意图一致。全部文件和已存在的同操作私有暂存先核验，再以专用事务授权恢复发布阶段；剩余文件全部准备、fsync、复核后逐个原子发布，已为 after 的文件不重复覆盖，最后复用 I302 联合提交。取消只在原子发布前生效，保留可回滚的 pending；发布开始后不强制中断。失败不清除现场、不改写原意图、不猜测安全重算，来源/凭据/CLI/路径/密文/外改/未知暂存不匹配整组停止。原ID已完成优先重放持久收据，无需旧来源或密钥链。

I303 恢复方向合同：仅新登记并持久标记 projectResumeContract=1、configRecoveryDirection=publish 的项目操作允许续交；旧操作仍只允许明确回滚。进入 rolling_back 的同一事务先永久标记 configRecoveryDirection=rollback，启动分类和失败分类不得擦除，回滚中断后禁止转为续交。专用恢复事务必须再次核对原意图、来源、全部锁/真实哈希与凭据，不能放宽通用 set_config_pending_phase 的 recovery_required 门禁。验收包括 SQLite 重开、零/部分/全部已发布、原ID重放、实际密文解密、来源与认证变化、外改及未知暂存、取消、回滚方向、SQL/外层COMMIT失败及再次重启；隔离夹具不代表真实CLI/密钥链/Tauri或跨平台验收。生产IPC及恢复界面另行接通，未接通前不得宣称完整项目切换已交付。

I302 项目原生联合提交合同（2026-10-27，P6/P7/P13/P14/M3/M4/M8/M15/T14，编码前登记）：后端完成入口只消费真实冻结计划、I301生成结果与调用方仍持有的全部目标锁；在同一凭据锁内用原文件重新组合，逐字节及归属核对原生成结果，拒绝凭据轮换、正文/归属篡改与文件集合变化。提交前及事务结束前读回全部目标哈希并核对目标锁；Repository复核I300完整意图、全部published阶段及真实来源，检查变化文件的已封存/已索引加密回滚点和首写恢复点，再一次事务更新内部工具/模型/资源绑定、文件快照、归属、项目结果与config结果并删除pending。失败不撤销已发布文件，不丢失pending和恢复点；普通通用完成接口继续禁止项目committed。最终归属使用既有非秘密MCP配置及凭据引用、Prompt摘要manifest格式，单独保存在projectNativeReceipts，不持久化原文件、目标正文、Prompt正文或凭据值；省略/仅剩旧归属的MCP须有禁用墓碑，避免旧启用收据复活。MCP/Prompt单工具读取、项目来源冻结与MCP删除引用检查共同消费项目收据，后续单工具收据能正常覆盖。原ID完成重放只读取核实后的持久结果，不再要求旧来源或重写绑定。新入口仅后端内部，无生产IPC；实际路径/当前CLI授权、全组发布编排、Skills目录、重开后补交和产品恢复流程仍须后续完成。验收覆盖真实隔离文件的组合/密文恢复点/原子发布/联合提交、SQL与外层COMMIT失败、来源/凭据/目标/归属漂移、缺少文件发布或恢复点、同ID幂等与后续单工具归属读取；不据此扩大真实CLI、系统密钥链或跨平台范围。

I302 实施结果（2026-10-27，局部）：完成入口已将真实已发布文件快照、内部工具/模型/资源绑定、非秘密MCP归属、Prompt摘要manifest、两类完成结果及pending清除放在同一SQLite事务；提交前后复核目标锁、真实哈希及凭据。完成时重新组合并比对正文/归属，原ID完成后只重放持久收据；最新项目与单工具归属互相衔接，资源省略及旧绑定消失保留禁用墓碑。项目pending期间的MCP删除/凭据变更保护、收据与恢复点计划限额及重启状态拒绝边界见§20.2。最终项目回归125通过，MCP回归60通过/4忽略，Prompt回归61通过/4忽略；Rust检查通过，77条未使用代码警告保留。证据为Windows隔离SQLite、真实文件原子发布和内存凭据，不代表真实CLI、系统密钥链、Tauri或跨平台联合。生产项目发布编排、重启补交、恢复界面、Skills目录及历史正文仍未完成或未验证，不提升整项状态。见[项目原生联合提交](验证/2026-10-27-项目原生联合提交.txt)。

I301 项目配置正文组合合同（2026-10-26，P6/P7/P13/P14/M3/M4/M8/M15，编码前登记）：Application 以 I298 的冻结真实来源和后端读取的原文件字节生成实际 Provider/MCP/Prompt 配置正文，输出含 SecretValue 正文、由实际字节计算的 I300 文件计划和仅供后端联合提交的归属材料；不接收前端正文、自由投影闭包或任意 ownership JSON，不调用单工具服务逐个提交。输入每文件包含真实工具、已声明逻辑身份、规范化绝对路径、精确 CLI 版本/revision 和 SecretValue 原文。计算前后在数据库事务复核准备来源，并持有凭据锁与既有 ExportSafetyService，核对非秘密配置/Prompt/归属来源，前后复核密钥链库存与值；生成目标字节不写文件、pending 或绑定，不返回 IPC。按工具计算全部所需主配置/伴随/MCP/Prompt 文件，缺项、额外项、规范目标重叠或同工具 CLI 身份不一致整组拒绝，最多8文件、原/目标正文各合计64MiB，Prompt最多200项/8MiB。Provider仅接受Direct、API Key、显式记录且启用的唯一default模型映射；旧未记录、缺失模型、非default映射、空Provider或路由模式稳定不支持，不猜测首模型。Codex Provider与MCP合并到同一TOML，Gemini认证与MCP合并到同一JSON，其他字段/区外Prompt字节保留；Gemini dotenv主文件沿用既有严格适配器。最新MCP归属只按工具/实体/实际路径核对，未知同名节点拒绝，快照外禁用与仅存在旧归属的节点均生成真实移除；Prompt按有效启停/顺序和已提交manifest合并，旧归属覆盖实体移除，悬空启用资源拒绝。所有旧归属先反序列化核对，损坏/跨工具/跨路径不忽略。Skill元数据或目录归属存在时稳定不支持，不能把目录当文件或跳过后宣称全项目完成；后续目录编排需纳入。此纯生成入口只复用已声明格式/协议，实际工具路径解析、当前CLI核对、目标锁/原哈希重核、恢复点、原子发布、ownership与绑定联合提交仍由后续编排负责，不能凭字节生成开放写入。验收使用真实项目来源、编译契约和隔离文件，覆盖同文件保留式组合/秘密投影/模型、资源启停移除/顺序/旧归属冲突、完整目标集、损坏/超限/版本/来源漂移/密钥链故障与零发布；真实工具/Tauri/跨平台结论另记。

I301 实施结果（2026-10-27，P6/P7/P13/P14/M3/M4/M8/M15，局部）：Application 已消费真实冻结来源生成 Claude/Codex/Gemini 的 Provider/MCP/Prompt 正文与 I300 文件计划，保留共享文件的用户配置与 Prompt 区外字节；资源禁用、省略和仅剩旧归属生成真实移除。凭据检查在注入前执行，生成前后复核库存、值与数据库来源；损坏收据、文件集合/哈希/身份不符、来源漂移、超限及 Skill 目录范围稳定拒绝。新增18项包含于项目快照回归118通过、0失败、0忽略，Rust检查通过并保留72条未使用代码警告。无生产发布IPC，未写工具文件、pending或绑定；当前CLI/路径授权、目标锁/恢复点/原子发布、ownership/绑定联合提交、Skills目录与真实跨平台验收仍未完成或未验证，不提升整项状态。Prompt稳定需求引用已核对为M8/M15，未新增或重编号。见[项目配置正文组合](验证/2026-10-27-项目配置正文组合.txt)。

I300 项目原生发布意图登记合同（2026-10-26，P13/P14/T14，编码前登记）：将 I298 的真实准备计划与 I299 的逐文件 pending 绑定。输入仅为后端私有 ProjectApplyPlan 与 1～8 个非正文文件计划，各文件显式提供真实 ToolId、已声明 path_id、规范化路径、原/目标哈希、预定暂存路径、精确契约/CLI 版本和 CLI revision；不接受任意 targetState/sourceVersions JSON。Repository 同事务重读原请求、项目实际版本、原/有效快照摘要、完整观察摘要及发布来源摘要，拒绝来源漂移、PreviewOnly、空有效工具、遗漏/额外工具、重复规范目标及不一致工具契约。持久意图仅含原请求、上述摘要和非敏感文件身份，不含 Provider/MCP/Prompt/Skill 正文或凭据引用；意图摘要同时绑定 cursor 与 pending。登记与同 ID 重试核对完整意图及逐文件计划，SQL 或外层 COMMIT 失败不留下半组记录；重试不能用相同 requestHash 改动目标。数据库重开后按原意图重建并复核来源计划，恢复读取不绕过已持久化 recovery_required 状态，不自动继续写文件。初版意图冻结文件哈希，存在此意图的项目发布不得通过通用 rebase 变更计划，返回稳定 unsupported_version 并保留原恢复依据；后续须以专用事务演进重算收据。此登记只建立真实业务来源与恢复计划的联系，不是工具文件发布授权，不提供 committed 路径，也不注册生产 IPC；实际组合投影、精确路径/运行时验证、ownership/绑定/文件联合提交及产品恢复入口继续实施。验收覆盖真实项目和双工具登记/重开、零正文/引用持久化、来源/原请求/文件/契约漂移、旧/其他操作 ID、完整集合、pending 预约、SQL/真实 COMMIT 故障和原 ID 重试；不以该结果提升整项验收。

I300 实施结果（2026-10-26，P13/P14/T14，局部）：真实项目准备计划已能通过 Application 接口登记带原请求/来源摘要的完整双工具 pending，数据库重开可重建来源计划并保留恢复状态；登记不修改工具文件和内部绑定。cursor/pending/逐文件归属/暂存身份联合复核，同ID改目标、来源漂移、未知契约和通用重算稳定拒绝。意图上限8MiB、cursor额外预算512KiB，SQL读取先限额，文件集合最多8项；不保存来源正文/凭据引用。新增14项包含于项目/配置/恢复点相关171通过、1忽略、0失败，Rust检查通过并如实保留50项dead_code；首次新增预约夹具重复项目目录导致1项失败已修正后复测，部分发布/重开/双工具真实密文回滚通过。未重复Rust全量，未改前端；仍无生产项目发布IPC或实际组合投影/联合committed能力，真实CLI/密钥链/Tauri/跨平台未验证，不提升整项状态。见[项目发布意图登记](验证/2026-10-26-项目发布意图登记.txt)。

I299 实施中补充合同：迁移前恢复点必须作为单文件通过现有恢复候选校验，不能残留WAL/SHM；失败保留原库和备份。回滚已恢复文件但收据SQL/外层COMMIT失败时，必须立即重新标为recovery_required，可原ID安全重试，不能要求先重启。该补充关联T13/T14，不扩展原生投影权限；具体证据另记。

I299 实施结果（2026-10-26，P13/P14/T13/T14，局部）：v10迁移、类型化项目/工具父所有者和逐文件工具身份已接通所有既有单工具原生调用方；恢复点、重算、启动分类和明确回滚按原始逐文件归属执行，部分发布/SQL/真实COMMIT失败及重开恢复通过。新增13项；相关51通过/1忽略，Rust检查通过并保留41项dead_code。全量1368通过/2旧版本断言失败/39忽略，同步项目v3与主库v10断言后对应链路复测30通过/1忽略，未重复全量。修复迁移前备份残留WAL/SHM，v9加密恢复点迁移后可实际恢复；格式/差异/77编号核对通过。项目原生成功提交仍关闭，生产项目pending创建、投影/绑定/ownership联合收据、Skills目录与真实跨平台未完成或未验证，不提升整项状态。见[多工具配置待恢复与逐文件归属](验证/2026-10-26-多工具配置待恢复与逐文件归属.txt)。

I299 多工具配置 pending 与逐文件恢复合同（2026-10-26，P13/P14/T14，编码前登记）：配置发布计划显式区分 Tool(ToolId) 与 Project(UUID v4) 所有者，每文件必须携带真实 ToolId。单工具原生调用方仍只允许同工具文件；项目操作使用 project_native_apply、config_publish/project 归属，父 pending.tool_id=null，不能伪造代表工具。数据库迁移v10在一致性备份后同事务重建pending/文件/结果表，保留旧字段和记录，以旧父tool_id回填每文件归属；保留外键/索引，历史备份仍接受v5～v10。项目文件计划只接受1～8个目标，与既有文件组预算一致；全部规范化路径须唯一，各工具均检查接管与既有pending预约，同项目不能并行创建第二个原生pending。同ID必须核对所有者及文件归属，不能只信相同requestHash。恢复点登记、恢复点索引核验、重算和回滚按每文件ToolId检查，恢复计划串换操作/工具/源哈希时失败关闭。启动对项目原生pending仅归类recovery_required，明确回滚复用全部目标锁、密文解密、哈希重核和已有文件发布能力；部分发布/恢复中断保留原记录，未发布目标不改写。通用完成接口禁止把project_native_apply标成committed；未来须由项目绑定/ownership/逐文件收据联合事务提交成功。该通用模块接入现有单工具调用方，但本增量不注册项目原生发布IPC，不创建生产项目文件操作，也不扩展外部工具契约或Skills目录兼容。验收含旧v9待恢复操作迁移与备份、双工具文件/加密恢复点隔离、跨工具/接管/同项目预约冲突、同ID改归属拒绝、部分发布/SQLite重开分类/完整回滚、错误不泄密和历史单工具回归；项目原生业务仍须后续编排。

I298 项目发布来源冻结合同（2026-10-26，P13/P14，编码前登记）：I296 的 prepare_apply 在原 SQLite 事务中取得有效绑定计划后，一并读取选中 Provider 的当前元数据/模型/凭据引用以及全部实际与目标 MCP、Prompt、Skill 实体，形成不可 Debug/Serialize/Deserialize 的进程内来源集合。已有目标绑定按有效快照覆盖；快照外当前绑定也纳入集合，其目标禁用且 Prompt 顺序归零，与原提交一致；同实体不同路径/工具不混用绑定。未记录模型绑定继续返回 None，不从当前映射补造历史。来源含资源全局启停、实际配置/Prompt正文/Skill内容摘要与安装版本；不读取密钥链、工具文件或Skill实际字节，不把数据库摘要当文件验证。来源通过复用 Repository 读取，不绕过凭据 pending；缺失的被保留实体明确 None，不能生成原生成功结果。工具文件快照与已提交 MCP/Prompt/Skill 归属收据的最新版本摘要也纳入复核，但实际路径/正文/凭据引用仅留在进程内，不进入 API、日志、operation cursor 或项目导出。原 ProjectApplyPlan 冻结来源摘要，apply_prepared 在同一事务先重放收据，重建绑定计划与来源并核对两者；资源正文/启停/凭据引用/归属即使未改 revision，也必须拒绝旧计划。普通 project_apply 保持既有单事务和返回值；准备、丢弃和拒绝不写任何记录。来源流式哈希预算64MiB、单实体/收据最多8MiB、每工具最多1024个当前/目标联合绑定，工具最多32；超限与损坏稳定拒绝且不泄露原文。来源集合是后端原生编排输入，非文件发布授权，生产原生联合发布、每文件工具归属/加密恢复点和Skills文件核对仍须后续完成；不能以该集合或内部提交关闭 native pending。验收覆盖有效目标与快照外禁用、跨工具多路径、零写入、冻结正文与模型、凭据引用/未完成操作、同版本正文和归属漂移、收据重放、缺失/损坏/超限及事务失败。

I297 项目 Provider 绑定快照合同（2026-10-26，P13/P14，编码前登记）：ProjectToolSnapshot 增加可选 providerBinding；字段缺失保持旧 JSON/摘要及“未记录、不修改模型绑定”语义，不推断历史模型。新采集在有 providerId 时记录 { revision, configuration }，两字段均允许 null：revision 是当前绑定的存在/版本前置条件，configuration 是目标绑定（null 表示目标不存在）；正常采集两者同时有值或同时为空，逐项决议可仅更新观察 revision，保留目标配置。configuration 白名单为 enabled、sortOrder、完整 modelMapping（含 default），只支持数据库空对象 config_patch_json，未知 patch 稳定 UnsupportedFormat，不返回原文；不保存凭据、认证头或任意专属 JSON。模型映射最多200项、键值非空且最多200字符并无控制字符，发布内部绑定前逐一核对目标 Provider 模型，旧版缺失不默认清空。预检单独展示 provider_binding 的版本/存在冲突；use_current 接受当前存在/不存在版本而保留快照目标，keep_local 跳过该绑定修改，保留 Provider 父项时也跳过其绑定。全工具 Provider 绑定的有界完整观察进入原摘要，延后提交不能绕过增删或正文漂移。确认在既有 SQLite 单事务对选中 Provider 绑定执行 CAS 更新、新增或删除，其他 Provider 绑定保留；回滚记录原白名单配置及发布后存在/版本，整批先核对，恢复原配置或原不存在状态，版本单调增加。删除后回滚使用原版本+2，操作收据先重放；外部不协作修改的 ABA 不由版本号消除。项目导出升为 v3，导入 v1/v2/v3，v1/v2 不得携带新字段；便携导入重映射绑定版本，不复制来源设备版本。验收覆盖采集、三态兼容、映射替换与其他绑定保留、增删/版本冲突决议、来源漂移、幂等、回滚、事务失败、导入导出及便携版本重映射。该增量仍仅提交内部绑定，原生多资源发布保持 pending；非空专属 patch 和原生缺失模型快照继续稳定拒绝/未开放。

I296 项目应用准备/提交边界合同（2026-10-26，P13/P14，编码前登记）：提取现有 I292～I294 项目检查和决议为同一只读计划生成核心，现有 project_apply 在原单事务中调用该核心并保留原收据/回滚语义；后端另可准备不可变、不可从 JSON 反序列化的进程内 ProjectApplyPlan，供原生发布编排先消费有效快照，准备不登记操作、不改变绑定、不访问文件或凭据。计划冻结完整原项目快照摘要、实际项目 revision、最初完整绑定观察摘要、处理后有效快照及摘要、原请求与请求哈希；保留/跳过工具不能缩小原观察范围。延后提交在同一 SQLite 事务内先重放原操作收据，再重新生成计划并逐一核对上述来源，过期、丢失或冲突整批拒绝。未携可选前置条件的旧请求也由计划实际观察值阻止准备后的变化；已占用操作 ID 不允许作为新的准备意图，提交同 ID 仍重放原结果。延后提交仍只执行既有内部绑定事务并明确返回原生投影 pending，不授予原生发布成功权限；未来原生文件/ownership/收据联合提交须另接实际 pending 证据，不能调用此接口伪装文件已成功。验收含准备零写入、冻结与原请求防变、项目/快照/快照外绑定/保留工具漂移、三类资源决议、空有效计划、SQL与COMMIT失败原子回滚、原ID重试/重开重放及原回滚。无新增 IPC、依赖、迁移或前端行为。

I295 同文件多资源投影合同（2026-10-26，P6/P7/P13/P14/M3/M4，编码前登记）：项目原生发布前先补齐可复用的单文件组合边界。输入仅为后端已核实的 JSON/TOML 格式、原始字节及有序的受管字段/投影闭包列表，不接受 IPC 路径、正文或凭据；中间与最终字节使用 SecretValue，闭包及步骤不提供 Debug/Serialize。同一文件最多 512 步、合计 4096 个字段、单路径最多 64 段、每段最多 512 字节、每代正文最多 64 MiB；步骤为空、字段为空/重复/祖先重叠时在执行任何闭包前拒绝，JSON 重复键、标量父节点转换、越界字段修改和不支持格式返回稳定错误，不把后续步骤对前项或用户配置的覆盖当作成功。允许仅含声明后代的新对象父节点与空父容器产生/消失；根节点和未声明叶值不能变化，数组只可作为完整受管字段。逐步验证实际前后语义，成功只返回组合正文，不写文件或数据库；投影错误不带秘密/字段值。语义未变化的单步保留原字节，避免 Provider 与 MCP 不同序列化器的末尾换行/缩进震荡；解析树的字符串及对象键在释放前清理。

I295 接入范围：既有 Provider JSON/TOML 直连投影及 MCP 原生单条/批量预检与发布；Gemini dotenv 仍使用原有独立严格解析管线，不据此开放 dotenv 多资源组合。发布仍由原 group 一次登记整文件哈希、双加密恢复点、暂存/发布/收据，重算时对同一新基线重新组合；原 ID、归属、版本及 pending 门禁不变。验收含 Provider 与多个 MCP 在同一 JSON/TOML 的真实投影函数组合、相邻/祖先路径冲突、未知与秘密字段保留、后续越界拒绝、空/非法/超预算、无变化幂等、外部修改重算及部分发布/提交失败恢复回归。JSON 组合夹具不表示 Claude Provider 与 MCP 原生路径相同，Codex 既有 config.toml 的共用路径契约不变。此内部组合能力不等于项目多工具发布，项目绑定提交时序、Skills 目录发布与历史正文恢复仍需后续编排，未新增生产兼容范围或项目发布 IPC。

I294 项目逐项冲突决议合同（2026-10-26，P13/P14，编码前登记）：既有 `project_apply` 增加可选 `resolutionList`；每项以带类型的工具绑定或资源目标（工具、种类、UUID、相对目标路径）标识，明确选择 `keep_local` / `use_current`。预检返回去重的决议选项及是否可使用当前版本；缺失对象、歧义和无绑定快照的旧资源引用不能使用当前版本，不创建占位资源或历史正文；旧引用同时存在悬空绑定且没有任何已知版本时停止并要求先修复，不以零补齐未知版本。工具保留表示跳过整个工具；Provider 保留表示保留当前选择，资源保留表示保留该资源在该工具中的当前全部绑定，绑定保留仅保护该目标；当前资源正文均不修改；未跳过工具的绑定仍按原提交规则递增 revision，保留表示配置值保持。使用当前版本只更新应用计划中的观察版本，仍应用保存的模式/Provider/启停/顺序。父工具或父资源保留时，其依赖决议只能保留；重复、不完整、多余、不可用或矛盾决议整批拒绝。所有决议预检/执行必须携带项目 revision 和 I293 完整原观察摘要，防止预检后新增/消失冲突被静默处理；成功收据先重放，缺失/空字段保持旧请求摘要。`preview_only` 携完整决议仅预览有效快照差异，不写绑定，返回决议已核对标记及原范围摘要；主窗口须先显示此处理后差异，再以 `ask_each` 确认相同决议，失败仍重试冻结的原 UUID/请求。决议草稿接入离页/历史/关闭窗口及显式关闭对话框的未保存守卫；提交期间继续禁止关闭，结果未知时锁定选择，成功或确认丢弃后清除草稿标记。旧无决议 `ask_each` 仍严格拒绝冲突；KeepLocal 旧语义不扩展。提交和回滚复用原事务、原收据、原接管门禁与原生投影 pending 状态，不开放文件/网络/凭据能力。验收覆盖混合决议、父子约束、同 UUID 多工具/路径、旧引用/缺失/歧义、状态漂移、预检仅登记收据且不修改绑定、SQL 失败回滚、同 ID 重放与前端选择—预览—确认闭环；原生多资源发布和历史正文恢复仍未完成。

I293 项目配置差异与预检摘要合同（2026-10-26，P13/P14，编码前登记）：项目预检在原 SQLite 事务内读取当前工具模式、Provider 及完整 MCP/Prompt/Skill 绑定，返回类型化 `configurationDiff`，按工具展示当前值与快照目标。资源按种类、ID、目标路径匹配；快照未包含的既有绑定按现行应用规则展示为禁用，Prompt 顺序归零，不能显示为删除；缺失绑定仅展示目标及已有冲突，不冒充可新增。正文、连接认证、凭据和设备路径均不读取或返回，当前绑定单工具最多 512 项，超限停止预检。`currentStateHash` 为当前完整绑定观察值（含 revision、资源 revision 和直连/路由 Provider 引用）及预检冲突集合的 SHA-256；主窗口确认提交可选 `expectedCurrentStateHash`，必须同时提供项目 revision，在原收据重放之后、写入之前重新计算，所选工具绑定的新增、移除或变化，以及快照引用/当前资源绑定的版本变化均返回 `conflict` 并整批保持原状。缺失可选字段保持旧请求摘要与旧收据兼容；旧收据没有差异时明确显示未记录，不能伪装成无差异。执行结果记录实际有效快照的提交前差异，重试重放原差异；前端沿用 I292 原请求重试及忙碌保护。验收覆盖完整差异、同 ID 多路径、未列出绑定禁用、预检后新增/移除/变化、缺失引用、旧收据、同 ID 重放、摘要输入校验及 UI 展示。内部原子提交和原生投影待处理边界保持，逐项冲突决议与历史正文恢复仍未完成。

I292 项目应用预检版本与原操作重试合同（2026-10-26，P13/P14，编码前登记）：`ProjectApplyRequest` 新增可选 `expectedProjectRevision`（0～i64::MAX，缺失保持旧请求序列化/幂等摘要），预检和确认均由主窗口前端提交所展示项目的 revision。Repository 在同一写事务中先重放原操作收据，再联合读取项目 revision 与快照正文；期望版本不符返回 `conflict`，不更新工具/资源绑定或创建成功收据。前端仅对无冲突预检开放确认，确认使用既有 `replace_local` 的严格冲突拒绝分支，预检后新增冲突不得被 `keep_local` 静默跳过；此策略不会恢复历史正文或强制覆盖冲突。确认首次分配操作 UUID 后冻结请求，IPC 失败或回执归属无效时保留原 ID、项目版本和错误，再试仍提交原请求；重新预检才创建新执行意图。提交期间同步防重并禁用对话框全部关闭入口；失败留在原预检内，显示原操作 ID 和结果未确认信息。既有内部提交/回滚、活动接管门禁及原生投影待处理状态保持；不扩大外部文件/上游/凭据能力。验收覆盖过期预检/确认、预检后资源冲突、原收据跨版本重放、旧请求摘要兼容、SQL 故障回滚及 UI 双击/失败原 ID 重试/关闭保护。

I127 实施合同（2026-10-19）：项目列表、新增和编辑使用独立路由 `/projects`、`/projects/new`、`/projects/:projectID/edit`，编辑从类型化 `project_get` 按 ID 读取 SQLite 中的当前快照，不依赖列表分页或导航内存。无效 ID、缺失、加载失败和断开连接分别提示，不回退到新建或展示上一次项目。继续复用 `project_capture` 与 `project_save` 的资源/绑定修订和 CAS；保存失败保留草稿，相同请求重试使用原操作 ID，成功后返回列表并显示持久化结果。重新加载须经过未保存守卫，加载/采集旧回调不能覆盖新路由；保存提交期不可离开，浏览器历史和窗口关闭沿用已有全局守卫。此项不扩大项目原生投影能力，整项结果另记验收记录。

项目通过规范化目录路径识别。项目快照按工具保存模式、Provider、MCP、Skills、Prompt 的 ID、顺序、工具专属配置及版本标识（如 `updated_at`、`content_hash`），不复制完整敏感凭据。应用快照前检查资源是否存在、版本是否匹配；有变化时提示选择当前版本或从备份恢复，不把 ID 引用当成不可变历史内容。切换项目按工具执行安全发布流程，文件成功发布后再提交对应绑定；中途失败通过 pending 恢复。

本地快照采集命令 `project_capture` 接受唯一且非空的工具 ID 列表，在一次数据库事务内读取实际工具绑定、当前 Provider 的独立 revision，以及 MCP／Prompt／Skill 的资源 revision 和绑定 revision、启用状态、目标相对路径和顺序。工具没有绑定或存在悬空资源引用时整个采集失败，不制造默认工具状态。采集只返回非敏感引用，不修改工具或项目；编辑页确认保存后调用 `project_save`。`sourceRevision` 仅表示工具绑定版本，`providerRevision` 与 `resourceSnapshotList` 分别表达资源版本，禁止以工具版本代替资源版本。应用预检分别核对工具绑定、资源和绑定版本，预检成功不代表已发布到原生工具。

项目快照导出版本提升为 2；导入继续接受旧版 1。旧快照中缺少独立资源版本的引用仍可读取和保存，但预检返回 `version_unknown`，要求重新采集或显式处理，不能依据当前版本自动补齐历史版本。新字段在 SQLite JSON 中保持可选，不修改既有行和数据库版本；跨设备凭据与路径重关联仍受 D06 约束。

### 12.5 ADSN/1 配置快照（当前已实现的本地子集）

`export_snapshot` 生成类型化 `ADSN/1` ZIP，固定包含 `manifest.json`、独立的 `database.json` 快照 DTO 和 `resources/` 目录。当前 `database.json` 只包含 Provider、MCP、Prompt 与项目的非敏感元数据，不序列化 SQLite、WAL、操作记录、凭据正文、密钥链账号或设备绝对路径；资源目录暂不发布文件实体。导入必须重新计算归档 SHA-256，校验条目类型、清单版本和 `database.json` 哈希后才解析 DTO。

`export_snapshot` 的四类元数据通过同一 SQLite 只读事务收集，不在资源分页或类别之间释放事务；ZIP 编码在收集结束后执行，不直接复制活动数据库。`import_snapshot` 先返回资源计数和按身份／内容哈希计算的冲突预览，用户明确确认后才执行；支持兼容的 `keep_local` 和带完整哈希决议的 `ask_each`。实际导入先单独登记 `sync/app` 父操作和 `commitMode=atomic`，再在一个 `IMMEDIATE` 写事务中重新读取本机数据、计算冲突、执行全部资源的领域校验、写入四类资源及派生子操作结果，并提交父操作完整结果。四类进度只在最终提交后统一变为 4，不把事务内的未提交阶段显示为持久化进度。任何资源写入、父结果写入或 SQLite COMMIT 失败都会回滚本次全部资源及子操作，父操作另记失败和原 operation ID；可复用该 ID 重试。同 ID 的并发请求在写事务中先检查已提交结果，防止重复导入；相同 Prompt 在新的快照导入中跳过。

启动时仅对具有 `commitMode=atomic` 且缺少完成结果的未终结快照操作标记中断失败。旧版逐阶段提交的记录不带此标记，其进度与恢复依据必须保留；不能用新协议推断历史操作已整批回滚。该一致性规则的实施冲突与结论登记为 I24。稳定跨设备身份／凭据重关联、完整云同步 manifest 和资源实体仍未完成，当前本地子集不构成 D06/D12 的完整云同步交付。

本地子集逐对象冲突决议（I25）：`ask_each` 请求携带 `resolutionList`，每项包含资源种类、业务身份、预览中的导入／本地 SHA-256，以及明确的 `keep_local`／`replace_local` 选择。Provider、MCP、Prompt 当前以名称识别，项目以稳定目录标识识别；本机同名候选不唯一时停止预览／导入，禁止挑选任意对象覆盖。提交在同一写事务中重新计算完整冲突集合，要求决议逐项完整、唯一、无多余项且双向哈希相符；预览后新增、消失或变化的冲突均停止整批写入，要求重新预览。旧版 `keep_local` 请求仍兼容；空决议列表不改变旧请求幂等哈希。替换复用资源保存规则，保留本机 UUID、创建时间、凭据引用和未删除模型的能力／价格，资源 revision 递增；被引用模型、活动 Provider 禁用及凭据 pending 等既有约束继续有效。MCP／Prompt 的绑定集合按所选对象替换，已有绑定按真实 revision 更新，新绑定新增，快照中缺失的绑定删除；不发布工具原生文件。Provider 连接身份（URL、协议、认证类型）改变时清除已核实路由资格，要求重新核实；MCP 凭据槽位不兼容已有引用时停止，不删除密钥链。替换数量单独返回，任一保存或父结果提交失败整批回滚，已提交同一操作 ID 只重放原结果，不重复替换。

I395 D09 项目 Skills Unicode 父目录合同（2026-11-13，P13/P14/M12/T14，编码前登记）：沿用已核实显式工具根和普通文件边界，项目相对路径允许不引入额外非 ASCII 大小写映射的 Unicode 父目录（例如“参考资料/嵌套/run.sh”），最终文件名仍必须为 ASCII。路径必须先通过既有 UTF-8 512字节/32段/单段240字符、控制字符、设备名和穿越规则，且 Unicode lowercase 与 ASCII lowercase 相等；不做 Unicode 规范化或不确定别名合并。共享 Domain 校验由发现授权、组合、删除、恢复逻辑身份及恢复点校验共用，替代“整条相对路径必须ASCII”的过度限制；Platform 目标锁的非ASCII文件名、大小写敏感目录及跨副本身份门禁保持。首次发布、更新的ADBK首写点、禁用/再启用、中断后原ID续交、删除回滚、外改拒绝与缺失目录重建须以真实隔离文件/SQLite验证；源路径与归属保持原Unicode字节，逻辑身份仅执行现有ASCII大小写处理。普通配置ID和全部文件/字节预算不扩大；不新增依赖/IPC/迁移、不授予真实CLI/平台或跨设备资格，验收结果另记。

I395 编码边界补充：首次发布和删除回滚需要在预览后创建尚不存在的中文父目录，Platform现有“缺失父目录必须ASCII”也须限定放开。仅允许有效UTF-8且Unicode大小写转换分别与ASCII大小写转换完全相同的缺失目录分量；最终文件名仍由TargetLock保持ASCII门禁。归一化以最近真实祖先canonicalize为锚，不创建目录、不规范化Unicode；创建后及发布后必须重新核对同一目标身份。非ASCII大小写映射（包含已为小写的é）、链接/重解析点/硬链接、设备名/ADS、网络卷等门禁保持。独立应用锁目录、真实子进程持锁和进程退出释放须覆盖中文缺失父目录；原有ASCII和拒绝场景同组回归。Domain同样要求大小写双向稳定，避免发布计划到物理目标之间新增非ASCII折叠差异。

I396 D09 无大小写映射 Unicode 文件名合同（2026-11-13，P8/P13/P14/M12/T14，编码前登记）：在I395已有Unicode父目录基础上，项目Skill相对路径的最终文件名同样允许中文、数字标点及Emoji等无额外Unicode大小写映射的分量；整个相对路径仍须满足既有512个UTF-8字节/32段/单段240字符、设备名/穿越/控制字符规则，Unicode大小写转换分别必须等于ASCII转换。Domain不再额外要求ASCII文件名；Platform目标锁仅对这一精确子集放开最终文件名门禁，目标不存在时及已有文件canonicalize后均检查，保持同一UTF-8身份、现有锁命名版本和ASCII扩展名大小写协调，不做Unicode规范化或模糊别名合并。非ASCII大小写映射、无效Unicode、硬链接/重解析点/网络卷及原其他边界继续拒绝；不扩大未知工具、默认路径和平台资格。

验收必须覆盖中文目标的创建前/后及原子替换后身份一致、独立副本和真实子进程互斥/进程退出释放、外改拒绝、Unicode名称与ASCII后缀变体的锁和暂存身份一致；项目完整链须包括首次发布、更新/加密首写点、暂存或SQL失败原ID重开续交、删除回滚重建中文目录与零字节中文文件、禁用/再启用及重复恢复。8.3短名若系统实际提供，须记录观察到的别名并核对相同锁；系统不提供则明确未验证，不以同字符串冒充别名。结果在交付记录独立留证，不凭单纯解除判断声称完成。I395历史记录保留，本轮只替代非ASCII最终文件名中上述子集的未完成范围。
I397 D09 项目联合原生验收合同（2026-11-14，P6/P7/P8/P13/P14/M4/M8/M12/T14，编码前登记）：沿已核实Windows/Claude Code2.1.220/显式CLAUDE_CONFIG_DIR和I396文件名边界，通过ProjectService生产预览/发布/续交入口联合Provider、MCP、Prompt、Skill，不替换CLI/路径授权、不调用in_isolation入口。测试使用随机有标记目录、摘要固定真实CLI、系统密钥链中随机凭据和127.0.0.1合成模型；不接触真实账号或用户原生目录。首次原生文件内合成认证原文的首写恢复点必须ADBK加密并可由系统密钥链解密；SQLite/导出/日志/应用目录不含凭据正文，结束清除本轮密钥链引用并核验。

验收样例：初始预览零文件改动；联合发布后真实CLI请求确有Provider模型/认证、受管Prompt、MCP工具发现及调用、Skill发现/加载及Read中文资源结果；更新后SQL完成故障保留pending，关闭SQLite重开并原ID续交/重放；删除完成故障回滚重建中文/空文件，实际CLI继续发现资源；干净禁用后三类资源不再注入且原用户配置保留，再启用恢复。模型只返回固定文本和明确工具调用，不把模拟模型理解能力计为真实账号验证；原生读到的内容必须在后续请求中实际观察。失败保留源现场/日志，不降低生产拒绝规则；若暴露生产缺陷则在现模块修复再验证。未执行Tauri界面和其他工具/平台，不借此提升77项整项状态，结果另记。
I397 原生复现后的修订（2026-11-14，编码前登记）：真实CLI在首轮正确读取Provider/Prompt/Skill/中文资源/MCP后，正常向独立MCP文件.claude.json加入运行字段，次轮预览因历史整文件哈希不同永久返回external_modified；现有读取/刷新入口不更新该快照，不能以清除快照或改测试文件规避。仅对Claude已核实独立mcp_user文件允许安全重读组合：旧快照须synced且fileHash=desiredHash、projectionVersion为已知project-native-v1/mcp-user-v1，至少存在一条合法同工具/路径旧MCP归属；所有归属节点（含禁用墓碑）与按原凭据引用重建的旧投影语义相同，未知agent-dock节点继续拒绝。新增/修改非受管运行字段或非受管MCP节点从真实新正文保留；受管节点改写/删除/禁用节点外部复活、损坏归属/缺钥/坏快照状态、Provider/Prompt/Skill文件外改继续拒绝。现有每次预览/发布的真实哈希、冻结确认意图、全部目标锁、来源重核对和发布前哈希不放松；预览后再次变化须重新预览，不自动覆盖。该判断属于Application组合，Repository不改快照或伪造同步状态；最终文件发布与SQLite快照原事务共同更新。新增隔离正反样例与同一真实链回归证明，不扩大其他工具/共享配置文件范围。
I398 D09 Codex项目联合原生验收合同（2026-11-14，P6/P7/P8/P13/P14/M4/M8/M12/T14，编码前登记）：沿已核实Windows/Codex0.162.1/显式CODEX_HOME，以摘要固定真实CLI和ProjectService生产预览/发布/续交入口联合Provider、MCP、AGENTS.md和Skill中文资源。隔离随机标记目录/唯一PATH、系统密钥链随机凭据、回环Responses合成模型及stdio MCP；系统Known Folder共享Skills根须实际不存在，不伪造环境覆盖或读取用户Skill。CLI显式Skill名称加载正文，模型明确请求只读MCP工具，该工具从已发布中文资源实际读取内容，结果必须由CLI带回后续模型请求；禁用时Prompt/Skill/MCP均不注入，再启用恢复。保留config.toml用户注释/未知字段和auth.json原字节；含认证原文首写点须由真实密钥链解密比对。更新后SQL完成故障关库重开原ID续交/重放；删除中断回滚重建中文目录及空文件，CLI重新观测；预览后外改继续拒绝且文件不变，重新预览的安全边界不借本验收放宽。测试只归档脱敏布尔观测/受限日志/源码，不保存原始请求或原生认证配置；结束清理全部本轮密钥链引用并独立只读审计。若真实CLI正常活动暴露生产缺陷，先登记精确合同再在原模块修复。不改变版本/路径/协议资格，不声称Tauri/真实账号/其他平台或全部77项完成，结果另记。

I398 原生复现后的修订（2026-11-14，编码前登记）：项目声明的file_path沿既有Windows大小写折叠身份冻结，首次原子创建因此把Skill入口实际命名为skill.md；Codex0.162.1的固定源码loader/discovery按basename精确比较SKILLS_FILENAME，真实CLI不会发现该入口。保留归一化身份、锁命名、冻结意图、恢复点和现存pending格式；仅对合法固定Skill根入口逻辑身份，发布后在既持目标锁/不可取消阶段将实际最终文件名校正为SKILL.md，普通资源名和其他工具配置不改名。校正必须由Platform核对普通文件、目标身份/内容哈希、ASCII大小写等价及实际目录项，采用同一身份的Windows原子重命名并复核/刷新父目录；已有小写入口也须可在无正文变化的项目发布中校正。校正失败保留pending，续交即使正文已发布也重试此步骤；删除回滚和重复回滚在恢复正文后同样校正，不能靠改测试文件让CLI通过。不声称文件正文原子替换与名称校正构成单次原子系统调用；两步之间中断通过同一持久意图恢复。新增Windows真实目录项断言覆盖初次创建/旧小写入口/续交/删除回滚/重复及外改拒绝，原生CLI链与既有Claude链均须复验。非ASCII大小写/大小写敏感目录/链接/跨进程外改门禁保持，不扩大版本或平台资格。

I398 禁用预览复现后的修订（2026-11-14，编码前登记）：修正实际SKILL.md名称后，两种真实CLI均完成启用和更新观测，但禁用预览将真实大小写目录项与数据库小写快照补偿路径重复加入，错误拒绝共享物理目标。授权层只在补偿缺失快照文件时按既有Windows ASCII折叠键去重，保留实际目标文件名、摘要和存在集合；其他平台精确匹配规则不变，真实源目录内部的大小写冲突仍拒绝。新增生产合并逻辑边界测试，并重跑两种CLI完整禁用/回滚/再启用链。

I399 D09 桌面联合验收合同（2026-11-14，编码前登记，P6/P7/P8/P13/P14/M4/M8/M12/T14/T1）：重新构建当前生产release并生成全新空config便携产物；保留I394原发布目录不启动不改写。真实Tauri嵌入页面/CDP操控项目采集保存、应用预检、原生预检/明确确认、禁用再启用及待恢复入口，不替换前端API或后端授权。仅在随机有标记的独立测试便携目录启动，固定摘要Codex0.162.1和系统Known Folder共享Skills根实际缺失、唯一PATH及显式CODEX_HOME，不读取真实工具配置/账号。Provider凭据经生产安全上传IPC进入系统密钥链，其余起点通过正常IPC创建而不植入业务表；Skill源文件为最小中文资源夹具。回环合成Responses模型请求真实CLI调用只读MCP读取实际发布中文资源，并观察Prompt/Skill/结果回流。SQL完成故障只通过测试专用SQLite触发器注入，应用关闭后移除触发器，重启真实窗口由页面原ID续交/回滚；不伪造业务成功记录、不增加产品测试开关。逐阶段校验实际文件/操作收据/内部绑定及未受管字段，外改失败保持目标和恢复依据；原认证首写点实际解密比对、无凭据导出/日志、结束清理本轮随机系统引用并独立审计。若暴露生产缺陷先登记精确合同再在原模块修复。仅Windows固定版本和合成上游，不声称真实账号、其他平台或全部77项完成；发布产物与测试运行目录分离，结果另记。

## 13. 会话管理与用量统计

### 13.1 增量扫描

I232 已实现（2026-10-25，局部）：索引页面按持久收据区分解析失败、来源缺失、取消、普通失败和仍未知状态，error/missing 不使用“完成”或“无待处理”提示。解析失败展示有效前缀的提交字节与错误偏移，原生调用抛错后仅查询原操作并校验身份/来源/工具，不自动重发或续批。已提交结果核实成功后停止续批并保留原 ID，未知状态仍要求显式读取；有收据失败继续使用新批次、无收据失败重试原 UUID。来源/连接变化和卸载使运行代次失效，旧成功、错误、取消反馈和 finally 不污染新任务。现有原子批次、只读日志和版本门禁不变；类型及浏览器显式 IPC 替身证据见[会话索引终态与持久收据核对](验证/2026-10-25-会话索引终态与持久收据核对.txt)，真实桌面联合未验证。

I231 已实现（2026-10-25，局部）：发现页使用独立读取状态和同步重复请求门禁，区分首次读取、重新发现、失败、桌面连接不可用和成功空结果。失败在第三方 shadcn/ui Alert 中显示并从原入口重试，不误报日志为空或工作区离线；已有列表保留并标明上次成功结果，重读或失败后禁止旧记录进入索引及修改工具选择。会话查询与日志发现的忙碌状态独立；全局刷新和工作区卸载按请求代次使旧成功、错误和 finally 失效。发现仅复用 session_discover 只读链路，不改变原生来源版本、索引路由及后端安全检查。TypeScript 与浏览器显式 API 替身局部证据见[会话日志发现状态与重试](验证/2026-10-25-会话日志发现状态与重试.txt)，不代表真实 Tauri/本机日志或跨平台验收。

会话索引/恢复的CLI入口按I77解析：已选受管Codex必须核实完整三件套及实际精确版本，使用固定绝对exe；未选受管及其他工具保留唯一PATH来源核实。安装锁、选用锁和文件租约覆盖操作，损坏不隐式回退；工具配置发现/发布按I78复用同一入口归属与选用修订核对，保持各工具精确版本契约。

`session_files` 记录文件大小、修改时间、字节偏移和尾部指纹。

扫描规则：

- 文件不存在：标记索引失效。
- 文件长度增加：验证上次已提交字节偏移前的既定窗口指纹，匹配后从该偏移继续读取；不是比较新文件末尾与旧末尾。
- 文件被重写、截断或尾部指纹变化：重新扫描。
- 单个文件解析失败：记录错误，继续处理其他文件。
- 会话、消息、用量事件、去重映射和扫描游标按批次事务一起写入。

会话适配器固定使用 UTF-8、最多保留 64 KiB 不完整尾行缓冲，偏移只推进到完整解析并提交的原始行边界。I66 后的新游标在既有 tail_fingerprint 字段保存 `sha256:<整个已观察内容的摘要>`，下次对旧 file_size 范围重算核对，早于末尾窗口的同大小改写也会重扫；兼容旧版未带前缀的末 64 KiB 摘要，但首次升级扫描仍受历史摘要覆盖范围限制。读取后发生的非协作改写只能在后续扫描发现，不宣称文件与 SQLite 能跨进程原子提交。

通用字段猜测解析器仅保留为内部测试夹具；生产索引复用同一批事务核心，通过 I66/I67/I68 的版本化原生解析器读取。单行上限 10 MiB、单批最多1000个展开事件，同一原始行不拆批，单条正文与元数据分别最多1MiB、每行展开总字节最多10MiB。有效前缀与扫描游标、会话消息、用量、文件状态同事务提交；格式／凭据检查错误保留偏移并提交已核实前缀。Windows Claude Code 2.1.220、Codex 0.162.1 和 Gemini CLI 0.64.0 主会话按 I66/I67/I68 开放；其他版本/平台仍返回 unsupported_version。Codex/Gemini增量回放已提交前缀恢复原生状态，不重复持久化或计费。config/sessions 仍可只读发现，不能用通用 JSONL 冒充生产适配。

### 13.2 会话消息

I392 原生日志桌面联合验收合同（2026-11-12，S1/S3/S5/S8/U1，执行前登记）：复用已核实的Windows Claude Code 2.1.220、Codex 0.162.1和Gemini CLI 0.64.0及既有隔离脚本，用回环固定模型响应生成真实CLI日志，Codex/Gemini使用非交互恢复追加；不使用真实账号、不执行模型工具。新固定程序目录采用I391与当前源码摘要匹配的嵌入资产debug程序，受限PATH唯一候选及三个显式原生根；不得植入索引或替换API。真实桌面从发现列表进入独立索引页，经明确确认提交，再核对持久原批次、详情正文/思考/已实际产生的工具事件、会话内搜索、恢复命令预览及用量计数；只预览命令，不启动交互恢复。正常退出、重启核对索引收据/消息/用量并再次索引验证不重复计费；退出后只读核对原生日志摘要及数据库。真实CLI连接的是回环合成上游，不得声明真实模型账号或全协议、图片和全部轮次组合已验；不改变已核实来源版本、原生写入资格及全部77项整项状态。任一步失败保留现场和原数据库，不自动清库或篡改日志来满足断言；发现产品缺陷先登记修复范围。

I392 桌面实测刷新容量缺陷与修复合同（2026-11-12，S1/S5/U1，编码前登记）：原生三工具联合索引和重扫已通过，但真实WebView导航重挂后出现大纲读取队列满；TaskScheduler普通8项try_acquire与工作区refresh一次21项Promise.all、随后10工具绑定/多Provider额度无界读取不匹配。保留后端8/4及LockBusy规则，不给长任务控制通道资格；工作区刷新将独立读取分为至多4项一批，每批后校验原请求仍有效，过期不启动后续批次。后续绑定和额度读取各顺序执行，保留逐项失败、原数据保护、原请求代次及刷新busy语义，不自动重试任何写操作。正式组件验证受控延迟下刷新并发上限、两类后续读取、失败保留和卸载停止后续批次；最终重建前端与嵌入资产程序，在原索引库复验导航/刷新、明确错误重试、原收据/重扫/用量和原生日志摘要。先前成功证据与队列失败分开保留，不由此关闭I389历史问题或I378待查。

I392 实施结果（2026-11-12）：三种固定版本真实CLI日志经回环合成模型产生，正式新库未植入索引，真实WebView/IPC明确确认索引并验证9/30/21事件、搜索/精确恢复预览及6请求用量；系统Codex0.166.0先被精确版本门禁拒绝，核验官方release摘要的0.162.1三件套后新生成隔离日志。实测Gemini大纲队列满，按上述合同仅改工作区刷新每批4项与后续额度/绑定各顺序读取；正式组件8项通过，前端及嵌入资产debug构建通过，修复后同库三工具导航/明确刷新后重入/显式重新读取大纲6组完整无alert。三轮明确重扫均新增0事件，最终12个索引operation完成；离线3会话60事件、6请求、9来源映射、四份原生日志摘要保持，额外重扫前后四类完整原始行摘要不变。API可见元数据脱敏及Serde小数表示单独归一核对，不用API摘要代替原始行比较。失败轮及执行环境切换退出未确认分开保留，后续应用与审计exit0。未验证真实账号/密钥链、全部组合、原失败轮大纲重试按钮及跨平台/最终release；不关闭I378/I389或I390完整失败轮，全部77项整项状态保持。见[原生日志桌面与刷新容量](验证/2026-11-12-原生日志桌面与刷新容量.txt)。

I391 会话消息真实桌面验收合同（2026-11-12，S3/S4/S5，执行前登记）：用当前工作树重建前端和嵌入资产Windows Tauri debug程序，放入全新固定程序目录，正式初始化后关闭应用再植入合成SQLite索引；原生工具目录及缓存均隔离。三种工具各建超过200事件的会话，覆盖文本/思考/工具调用与失败结果/错误/系统事件、合法内联PNG、可通过形态检查但不可解码的正文、远程/file/SVG来源及未加载尾部图片。通过真实WebView、正式CSP、真实IPC和界面分页/会话内筛选核对消息显示、图片自然尺寸/解码失败/元数据保留、禁用来源无网络请求、跨会话及明暗主题；不得替换API、图片结果或浏览器错误。窗口最小尺寸以正式配置为准，不为测试修改产品限制；UI源码需与重建产物摘要绑定。所有步骤失败留证，应用按正式窗口关闭，离线只读确认索引与来源文件保持。合成索引不证明原生解析器、真实账号、系统密钥链、其他平台或全部消息组合；不以本轮证据提升S3整项或全部77项状态。若发现真实缺陷，先登记原因与修改范围，再补最小修复和受影响回归。

I391 实测缺陷与修复合同（2026-11-12，S5，编码前登记，结果补明匹配边界）：正式WebView搜索空正文事件的fixtureCase元数据时返回0；Repository在查询长度达到3字符后只用正文FTS，短词才读metadata_json，与现有“搜索文本或元数据”界面不一致。会话详情查询保持正文trigram FTS，元数据在当前session_id/sequence/类型边界内使用参数化序列化metadata_json字面子串匹配，SQLite lower只折叠ASCII大小写，其他Unicode按字面匹配，JSON转义按序列化形式检索；单个事件两处同时命中只返回一次，顺序/limit+1/键集游标、返回脱敏、缺失会话及非法输入错误保持。不迁移FTS、不把元数据复制进新的索引，不扩展列表级正文搜索。引号、LIKE字符不得成为SQL/FTS操作符；测试须覆盖NULL/空正文元数据、超过200首屏、正文与元数据重复命中、类型/会话隔离、稳定分页、无命中/空查询/短词/转义/非法输入、重复读取不写库。原失败桌面证据保留，修复后重新嵌入程序并在同一索引重测。

I391 实施结果（2026-11-12）：最小Repository修复保留正文FTS并OR匹配当前会话元数据，无新依赖/IPC/迁移。新增2项行为测试，导航7通过/0失败，扩大session相关145通过/0失败/4忽略（34.04秒）；未重跑全量，I390原失败轮保持。重建前端及Windows嵌入资产debug程序，在同一675条合成索引、真实WebView2/IPC/CSP中三工具各13组消息、显式失败/待结果、6种图片场景真实解码、坏图反馈/元数据、禁用来源零请求、长文无卡片溢出、明暗对比度4.74/6.94和200→225/尾页均通过，加全局检查与正式退出共41条成功。重启后各会话元数据图片查询及Gemini坏图反馈保持，正式退出后只读675事件和3来源摘要不变、凭据/请求日志为0。原漏搜、导航busy和退出busy的失败轮保留；路由换key重挂触发refresh与实际IPC相符，脚本改为每次导航/关闭前等待正式刷新按钮可用，没有修改生产守卫。I389历史根因不关闭。合成索引不证明原生解析/账号/密钥链、全部消息组合或跨平台；仅局部补充I390尚缺的Windows WebView图片证据，全部77项整项状态保持。见[会话消息真实桌面与元数据搜索](验证/2026-11-12-会话消息真实桌面与元数据搜索.txt)。

I390 实施结果（2026-11-12）：SessionViewer保留图片来源白名单，合法来源无法解码时显示role=status反馈与原元数据；静态摘要不再误报未加载。首版来源useEffect重置在真实error先到达时清除新失败，改为提交新来源前重置；正式组件Chrome实际解码/保持原卡片挂载切换/跨会话/禁用来源零外部请求/工具消息/390与1100宽明暗布局共9组通过，对比度4.74/6.94，最终前端构建54.17秒通过。IPC为显式替身，未重建Tauri或证明原生日志、跨平台及真实账号。完整Rust首轮1700通过/1失败/39忽略（665秒）；旧Anthropic流式夹具独立复现parse_failed，按现有合同补身份/块生命周期和缓存零，生产协议不改；修正后路由198通过/0失败/1忽略（84.07秒），原全量轮仍失败。I378、I389待查与全部77项整项状态保持。见[会话图片解码反馈](验证/2026-11-12-会话图片解码反馈.txt)。

I390 会话图片显示合同（2026-11-12，S3，编码前登记）：只修复现有图片白名单范围的浏览器解码失败与摘要误报，不增加图片协议或文件读取能力。SessionViewer继续只接受现有四类栅格MIME、Base64与大小边界，远程URL、本地路径、SVG和不符合边界的输入不创建图片元素；合法形态但无法由浏览器解码的正文显示明确的可访问文本反馈，保留原始脱敏元数据，不伪装已加载、不自动重试或请求外部资源。失败身份按消息和当前图片源隔离，同消息的新源及切换会话可以重新解码，不让旧错误遮住新图片；虚拟卸载后可重新尝试本地内联解码，不声明持久失败缓存。静态“图片引用”摘要不再无条件显示“未加载”。真实组件测试须覆盖原生归一化source/direct URL形态、解码失败、禁用来源零请求、来源与会话切换、元数据/其他事件保留及深浅主题窄宽布局；浏览器与IPC替身、真实桌面/CLI证据分别记录。当前完整Rust默认并发回归另作跨模块证据，不以测试通过关闭未复现的I378或I389待查事项。

I389 实施结果（2026-11-12）：当前前后端重建后，Windows真实Tauri/WebView与系统剪贴板核对完整272事件轮次（首屏200及筛选1事件均不截断），注入writeText拒绝时真实IPC完整轮次/277事件会话降级且切换清除。独立续查完成真实二次确认删除、同来源保留、非空历史用量/请求详情一致；正式重启与退出后只读逐字段核对request_logs/usage_dedup保留。组合脚本在后续导航等待失败，复制子证据、独立删除/重启成功及全部中间失败分开留证；不称组合全通过，导航忙碌根因未证实。无生产改动，不重跑无关完整库。全部77项整项状态保持，原生日志/账号/自然剪贴板拒绝/其他平台仍未验证。见[会话轮次复制与删除历史用量](验证/2026-11-12-会话轮次复制与删除历史用量.txt)。

I389 桌面验收合同（2026-11-12，S7/S9，执行前登记）：使用当前代码重建的 Windows Tauri/WebView2 程序、全新固定程序目录和正式初始化的 SQLite；应用正式关闭后才植入合成索引。277 事件主会话包含 session_meta、唯一 Codex 轮次起止、超过 200 条初始窗口的正文、轮内无 turnId 系统事件及下一轮；同来源另有 2 事件会话。通过真实按钮和 IPC 核对单轮复制完整 272 事件且排除下一轮、筛选不截断范围，并以系统剪贴板实际读回（仅规范化 Windows CRLF）核对正文。仅注入浏览器剪贴板 writeText 拒绝以验证手动复制降级，不替换后端 API；降级正文须等于真实 artifact、旧剪贴板不变、切换会话清除旧正文。删除样例预置一条非空 request_logs 与 usage_dedup，经预览/二次确认删除主会话后，真实用量汇总/详情、同来源会话及原文件须保持；正式重启核对原收据，退出后只读比对历史原始行。失败保留现场与原始输出，不将合成索引、故障注入或本机通过视为原生日志/账号/全部平台支持。该合同不修改既有业务、协议资格或全部 77 项整项状态；结果另记。

I385 Windows真实桌面验收合同（2026-11-10，S2～S7/S10，执行前登记）：使用当前工作树重建的前端与嵌入资产调试程序，复制至全新隔离程序目录；固定config由正式启动迁移创建，应用关闭后仅对该测试库植入确定性合成会话/消息，不读取或修改原生用户日志、现有程序目录或凭据。通过真实WebView/IPC/SQLite检查列表/标题或消息搜索、详情分页/大纲定位、折叠、完整会话复制/Markdown下载及删除预览/确认；结果以页面、实际产物/原操作收据和重启后的库状态联合核实，不替换API实现、不注入模拟成功。若真实剪贴板或下载失败，应记录失败与降级行为，不将纯IPC调用当作系统保存完成。只有可稳定观察时才验实际在途取消，不通过延迟/替换后端来伪造竞争；未观察到取消窗口不计该用例通过。不得据此开放原生日志版本、工具恢复命令、秘密投影、真实账号或跨平台能力；release及正式便携包另建。进程按正式退出流程结束，失败保留本轮现场和日志。

I385 实施与局部验证结果（2026-11-10，S2/S4～S7/S9/S10）：FTS分支改用参数化非相关IN命中会话集合，保持短词fallback和原筛选/排序/分页。新增去重及组合分页边界回归；会话相关143通过/0失败/4忽略，最终嵌入资产Windows debug构建通过。使用同一隔离库/真实WebView与IPC验证标题和消息搜索（最终约142ms）、大纲跨页定位未加载事件、详情200→270、会话内搜索、显式失败步骤、折叠、实际Markdown下载、完整会话系统剪贴板及在途导出取消。下载与后端全文/摘要相同；系统剪贴板仅规范化Windows CRLF后全文相同，不称原始字节相等。主会话删除二次确认返回/提交、同来源其他会话、原文件哈希、重启原取消/删除收据均已核对；保留未等hash导航误删测试大会话、夹具字段、选择器与CDP saveAs等全部中间失败。没有非空历史用量、原生日志/真实账号/秘密场景、所有消息显示、单轮复制、跨平台及正式release/便携包证据，77项整项状态和I378待定位保持；本轮局部证据替代I382～I384对应真实Windows桌面未验描述，不扩展其余资格。见[会话真实桌面验证与全文搜索](验证/2026-11-10-会话真实桌面验证与全文搜索.txt)。

I384 编码前合同（2026-11-10，S6/S7）：完整会话Markdown导出及无轮次锚点复制在I382同一只读SQLite事务中读取头/数量，逐条解码并立即追加Markdown，不再同时保存完整消息数组。Repository提供仅在事务寿命内有效的类型化消息迭代器，Application负责渲染，不向上暴露SQL或连接；成功必须消费全部快照消息，否则返回稳定Internal。普通完整读取沿用该读取核心收集数组，完整轮次仍先按既有原生起止契约核对，不改变兼容范围。读取开始/头/数量之间、每32条及结束继续核对原操作取消；生成进度、脱敏格式、文件名、摘要、空正文/元数据、最终凭据复核及取消/完成事务不变。任意行解码、回调、取消或完成失败不返回部分产物，连接/事务随错误释放；并发替换/删除不能混用新旧快照。输出仍为完整内存产物且安全扫描仍可能分配副本，不宣称总内存有界、单事件可抢占或真实桌面/跨平台已验。无新IPC、迁移、依赖或外部能力资格。验收包含超过分页窗口的完整/空会话、逐条处理遇后续坏行、读取中取消、并发修改一致性、消费不完整拒绝及成功产物格式/哈希一致。

I384 已实现并局部验证（2026-11-10）：新增4项覆盖270条/空会话三出口一致性、后续坏行前真实SQLite取消、漏读/吞错拒绝与坏行终态、渲染中替换索引仍保持原快照。定向24通过，相关默认并发159通过/0失败/4忽略，生产Rust检查及格式/差异检查通过，长任务全部终态。4项原生CLI测试未执行，不计外部验收；真实Tauri/下载/剪贴板、CLI/账号、系统密钥链及跨平台未验证，全部77项整项状态和I378待定位保持。读事务持续到本次渲染/摘要完成，会延长期间WAL保留；输出/安全扫描副本及轮次数组仍占内存，未作整体峰值保证。见[会话逐条读取与渲染](验证/2026-11-10-会话逐条读取与渲染.txt)。

I382 编码前合同（2026-11-10，S6/S7）：完整会话导出/复制从当前已打开主库的可信路径派生独立只读连接，在同一个只读事务内读取会话头、消息数量和有序正文，不接受调用方路径、不创建另一主存储或导出暂存。主数据库互斥锁只用于取得已打开路径，不能覆盖正文扫描，否则持久取消无法登记。持久导出在开始读取、头/数量查询之间、每32条已解码消息及返回前，按原操作ID、会话归属、动作和运行状态读取主库中的取消位；取消返回cancelled，归属/状态不符停止，不返回部分artifact。标题/计数/正文保留同一SQLite快照，即使并发重扫或删除也不混用新旧结果；只读事务随成功、取消或错误释放，不在回调中持有主库锁。已有生成进度、凭据前后复核、最终取消/完成事务仲裁、响应未知和重启失败语义不变。单次SQLite语句/单条消息解码及系统密钥链调用不可强制中断；不宣称内存有界或真实桌面/跨平台验证完成。输入和输出沿原命令，无新增IPC、依赖、迁移或原生写入资格；验收样例包含读取中确定性并发取消、并发替换/删除后的快照一致、空会话、缺失会话、错误归属、重复调用和失败后的连接释放。

I382 已实现（2026-11-10，Windows隔离后端子范围）：完整读取已使用固定主库独立只读事务，持久导出接通每32条消息的原操作取消检查；4项新增及定向10通过，相关默认并发150通过/0失败/4忽略，生产Rust与格式/差异检查通过。4项原生环境测试未执行，不计通过；真实Tauri/下载/剪贴板、CLI/账号、系统密钥链及macOS/Linux联合未验证，其他门禁和全部77项整项状态保持。原始中止、输入/输出/失败与验证范围见[会话导出读取取消与一致性](验证/2026-11-10-会话导出读取取消与一致性.txt)。

I234 实施合同（2026-10-25，编码前登记，S9）：会话详情的删除入口必须导航到已有 `/sessions/delete?scope=indexed_sessions&sessionId=…`，由正式独立页面读取真实预览、明确保留项、勾选及二次确认、登记原 UUID/范围摘要和核对持久收据；详情组件不再直接调用删除预览/写入或维护平行确认弹窗。入口只携带当前详情会话 ID，不能复用列表中的其他选择；仅导航不创建操作或执行删除，断连或工作区忙碌时禁用。导航沿用工作区离页守卫，确认/发布保护与响应未知恢复复用 I179/I233，不扩大 D14 删除范围。输入、输出与失败仍走已有类型化 API → Tauri 命令 → SessionService → Repository，无新增后端能力。正式工作区显式 IPC 替身检查详情入口、两种范围、取消、刷新/历史、响应中断及守卫；真实桌面与跨平台另记，不借此提升 S9 整项验收状态。

I234 已实现（2026-10-25，局部，S9）：SessionViewer 删除入口仅通过工作区离页守卫导航到正式独立删除路由，只携带当前详情会话 ID；移除详情内的平行预览、直接提交及嵌套确认弹窗。工作区忙碌或断连时入口禁用；真实影响预览、二次确认、原 UUID/摘要登记、响应未知恢复与提交保护统一复用 I179/I233。TypeScript、12组正式工作区详情入口检查、21组列表删除回归及既有会话复制回归通过，IPC均为显式替身。320/768/1280×明暗主题六组无横向溢出，入口44px、键盘导航通过，文本对比度约6.33/6.09。真实Tauri/SQLite联合、系统读屏及跨平台未验证，D14未决范围和S9整项状态保持；见[会话详情删除统一入口](验证/2026-10-25-会话详情删除统一入口.txt)。

I235 实施合同（2026-10-26，编码前登记，S5）：会话详情的虚拟事件列表在会话、会话内搜索词、事件类型或展示页变化时必须回到列表顶部，避免新结果沿用旧筛选滚动位置而显示中段或空白；同一筛选下追加下一页、展开状态变化、恢复命令和其他无关状态不得重置滚动。重置边界由组件显式 `resetKey` 传入，不能通过首事件 ID 推断；仍沿用 I229 的 ResizeObserver 定位、用户交互取消和浏览器锚定关闭。只改变前端列表状态，不改变会话查询 API、分页游标或消息顺序；验证须覆盖同首事件的新查询、追加分页和无关状态。

I235 已实现（2026-10-26，局部，S5）：VirtualMessageList 新增显式 `resetKey`，由会话 ID、规范化搜索词、事件类型和页码组成；筛选/翻页/切换会话时滚动回到顶部，追加结果和复制恢复命令等无关状态保持当前位置。TypeScript、真实组件 API 替身回归和三宽度明暗主题检查见[会话筛选滚动边界](验证/2026-10-26-会话筛选滚动边界.txt)。真实 Tauri、桌面读屏及跨平台未验证，S5 整项不提升。

I236 实施合同（2026-10-26，编码前登记，通用前端可访问性）：所有复用第三方 shadcn/ui `DialogContent` 的关闭按钮必须保持至少 44×44 CSS px 的可操作区域，并提供中文无障碍名称“关闭”；不能依赖仅 28px 宽的 `icon-sm` 默认宽度。按钮仍由 Radix Dialog 控制关闭，不改变 `closeDisabled`、忙碌期间阻止关闭、焦点恢复或离页守卫语义。验证须覆盖正式会话详情弹窗及至少一种确认弹窗的尺寸、名称、键盘聚焦和深浅主题无横向溢出。

I236 已实现（2026-10-26，局部）：`src/components/ui/dialog.tsx` 的通用关闭按钮改为 44×44 区域并增加 `aria-label="关闭"` 与中文屏幕阅读器文本；继续使用第三方 shadcn/ui/Radix API，不改变关闭状态机。TypeScript、正式会话详情夹具和确认弹窗的尺寸/名称/键盘回归见[Dialog关闭按钮可访问性](验证/2026-10-26-Dialog关闭按钮可访问性.txt)。真实 Tauri、桌面读屏和跨平台未验证。

I237 实施合同（2026-10-26，编码前登记，S6）：会话 Markdown 下载必须将 Blob URL 锚点挂载到当前文档后触发原生下载，并在触发后延迟撤销 URL；不能在未挂载锚点时同步撤销，避免桌面 WebView 或浏览器尚未接收下载任务。下载内容仍只来自后端已完成安全检查的 `SessionExportArtifact`，响应身份、忙碌互斥、取消和结果未知边界保持不变；失败或归属不符不得创建下载。验证须覆盖文件名、正文、单次下载和 DOM 锚点清理。

I237 已实现（2026-10-26，局部，S6）：`SessionViewer` 下载 Markdown 时将锚点加入 `document.body`，触发后移除锚点并通过短延迟撤销 Blob URL；未改变后端导出、凭据检查、操作状态和取消语义。TypeScript、正式会话复制/导出夹具回归见[会话 Markdown 下载触发](验证/2026-10-26-会话Markdown下载触发.txt)。真实 Tauri/WebView 下载管理器和跨平台仍未验证。

I238 实施合同（2026-10-26，编码前登记，S6）：会话详情卸载或切换会话时，必须使在途的 Markdown 导出状态查询代次失效；旧状态响应不得覆盖新会话的导出任务、失败信息或忙碌状态。该边界只处理前端请求归属，不取消后端任务，也不改变导出操作的持久状态、取消语义或下载内容。验证须覆盖会话切换/卸载期间的迟到成功和失败响应。

I238 已实现（2026-10-26，局部，S6）：`SessionViewer` 会话生命周期清理同时递增 `exportStatusRequestRef`，使轮询及手动状态核对的迟到响应失效；既有复制、恢复命令和后端导出任务语义保持不变。TypeScript 与差异检查结果见[会话导出状态卸载隔离](验证/2026-10-26-会话导出状态卸载隔离.txt)。真实 Tauri/WebView 和桌面关闭生命周期仍未验证。

I239 实施合同（2026-10-26，编码前登记，P10）：Provider 顺序调整只能提交当前完整、未筛选且未分页的列表；每个 Provider 必须带当前 revision，任一版本冲突时整体拒绝。提交后按 `sort_order` 读取并持久化，重开数据库不得丢失顺序或未移动项；排序不应改变连接核验字段或其他 Provider 配置。验证须覆盖反向排序、SQLite 重开和不完整列表拒绝。

I239 已实现（2026-10-26，局部，P10）：`ProvidersPage` 仅在手动排序且完整列表可见时开放拖拽及上移/下移；`provider_reorder` 使用全量列表和 revision CAS，在单事务中写入 `sort_order`。新增重开数据库回归见[Provider 顺序持久化](验证/2026-10-26-Provider顺序持久化.txt)。真实 Tauri/WebView 拖拽与多进程并发仍未验证。

I240 实施合同（2026-10-26，编码前登记，P5/M5/T19/S6）：所有前端 Blob 导出入口必须将下载锚点挂载到当前文档后再触发，并在触发后延迟撤销 URL；业务组件不得直接同步撤销或依赖未挂载锚点。Provider、MCP、Prompt、项目、配置快照和便携归档的后端内容安全检查、凭据排除、文件名及操作状态保持原契约；便携归档可保留较长的 URL 窗口。验证须覆盖入口统一、TypeScript 和 DOM 下载触发边界。

I240 已实现（2026-10-26，局部）：新增 `src/lib/download.ts` 统一下载触发，Session Markdown、Provider/MCP/Prompt/项目 JSON、ADSN/1 配置快照和便携归档均复用；业务组件不再自行管理 Blob URL。浏览器/桌面下载管理器和跨平台仍未验证，见[统一导出下载触发](验证/2026-10-26-统一导出下载触发.txt)。

I241 实施合同（2026-10-26，编码前登记，S7）：会话复制先取得后端已核实的完整 artifact，再尝试系统剪贴板；剪贴板能力不存在或写入失败时，不得丢弃 artifact 或显示复制成功，必须保留当前复制目标的完整正文并提供可选择的手动复制入口。完整会话、Codex 完整轮次和单事件的范围提示必须明确；切换会话应清除旧降级内容，正常写入成功应关闭旧降级内容。不得改变后端索引范围、凭据脱敏或复制接口契约。

I241 已实现（2026-10-26，局部，S7）：`SessionViewer` 将剪贴板写入从 artifact 生成流程中分离；缺少 API 或写入拒绝时使用第三方 shadcn/ui `Card`、`Textarea`、`Button` 展示可选择正文，并保留完整会话/轮次/事件的目标范围。TypeScript、构建和差异检查见[会话复制剪贴板降级](验证/2026-10-26-会话复制剪贴板降级.txt)。真实 Tauri/WebView 剪贴板权限与桌面联合仍未验证。

I233 已实现（2026-10-25，局部）：删除页面按请求代次隔离提交，断连、选择/范围变化、原操作地址变化及卸载后，旧成功、错误与 finally 不覆盖新任务或提前释放其忙碌状态。内部登记本次 operationId/范围摘要保留原提交，提交期不并行读取入口收据；快速失败早于地址登记时保留结果提示，等待新地址核对，避免旧地址重复预览。响应未知仍仅只读原 ID，无收据且摘要相同须再次二次确认；不自动重删，也不扩展 D14 的文件、缓存或历史用量删除范围。局部类型/浏览器替身结果见[会话删除提交归属隔离](验证/2026-10-25-会话删除提交归属隔离.txt)，真实桌面与跨平台另行验收。

统一消息类型：

- 文本。
- 思考内容。
- 工具调用。
- 工具结果。
- 图片引用。
- 错误。
- 系统事件。

前端使用虚拟列表展示长会话，详情页支持按轮次折叠、会话内搜索、复制和 Markdown 导出。轮次／步骤边界、失败依据、工具调用与结果关联、图片导出及恢复命令必须来自会话契约；契约未核实的记录只显示原始事件和解析错误，不自行推断成功、失败或完整轮次。

长会话交互按 I229 保留当前详情的消息 ID 展开覆盖，虚拟卸载、分页和筛选不清除单条展开状态；全部展开/折叠清除覆盖，切换会话或卸载重置。筛选和展示页变化的滚动边界以后续 I235 为准。I350 将事件大纲扩展为全索引独立分页，显式步骤仍只覆盖已加载事件；跳转展开目标并选择所在展示页，ResizeObserver 与实际目标偏移连续三帧稳定后才设置焦点，用户滚轮、指针或键盘交互可取消待定位。列表关闭浏览器滚动锚定，避免与高度重算重复调整。搜索加载、失败、成功空结果分开反馈；失败使用页内第三方 shadcn/ui Alert 和原条件重试，分页失败保留结果与游标，旧条件、旧会话及卸载后的响应失效。正文结果数量明确为已加载，不把局部页解释为全量匹配总数。

I350 全索引事件大纲与定位合同（2026-10-28，S4/S5，编码前登记）：新增只读 `session_outline(SessionOutlineQuery)` 与 `session_message_window(SessionMessageWindowRequest)`，依次经过类型化 API、主窗口 Command、SessionService、Repository。大纲按会话 UUID 查询整个已索引会话，不受正文加载或当前筛选限制；按唯一 sequence 升序键集分页，每页 1～200 项，游标为上一页末 sequence 的十进制字符串，NULL 表示从首事件开始（包含 sequence=0）。仅返回事件 UUID、sequence、类型、时间及最多 120 个字符的正文摘要，不读取元数据、外部文件或图片，不推断轮次。无效 UUID、游标或分页返回 invalid_input，会话不存在返回 not_found；空会话返回成功空页。跨页索引变化通过重新读取获取，不承诺跨页固定快照。

定位输入为会话 UUID 和锚点事件 UUID，后端在同一只读事务核对归属，读取至多 24 个前序事件和包含锚点的至多 26 个后序事件，共至多 50 条；返回会话/锚点身份、事件列表及更早/更晚标记，沿用正文与元数据脱敏边界。跨会话锚点或已删除事件返回 not_found，不以相邻事件代替锚点。前端大纲独立分页、刷新和原页重试，定位显示独立上下文窗口，支持前后移动和返回原筛选列表；保留原正文分页、搜索、复制和折叠状态，不把窗口当作全会话。修改筛选、换会话、重读或卸载使旧定位响应失效；错误不丢弃当前已成功窗口，明确区分读取中、失败和成功空大纲。采用既有 shadcn/ui 与主题令牌，焦点定位复用 I229；未核实的原生来源门禁保持。无新增迁移或依赖，实施与验收另记 I350。

I351 会话发现来源隔离合同（2026-10-28，U1/S1，编码前登记）：增加无输入的只读 `session_discover_report`，经原主窗口 Command → SessionIndexService → Platform/Repository 返回 `SessionDiscoveryReport { fileList, failureList }`。固定来源为 internal_sessions、claude_code、codex、gemini_cli；每个来源独立发现，失败记录只含来源枚举及稳定错误码，不返回原始异常、绝对根路径或环境变量。路径解析、枚举失败或发现上限超出时丢弃该来源的本次候选，继续其他来源；失败来源的历史未发现记录不标为 missing，也不作为可索引候选返回。数据库读取损坏/失败仍整次失败，不能伪装成部分成功。保留每来源原有链接、文件大小、深度和版本范围；来源缺失目录仍按既有契约为成功空列表，全局发现候选上限 2000，超过上限的来源整体记失败且不加入结果。

I352 原生会话目录项故障隔离合同（2026-10-28，U1/S1，编码前登记）：在 I351 报告中为失败增加可空 `entryId`，仅使用既有 source_id 的工具前缀及路径哈希，不返回目录或文件原名。三种已核实原生 Platform 枚举新增报告结果；根校验、根枚举、总条目/候选上限失败仍整源失败；子目录打开、目录项枚举、元信息读取失败只记录该项并继续同源其他项。符合既有名称/层级的日志超过 100 MiB 时记录 body_too_large 并排除，不读取正文。每来源至多 100 条目录项错误，超出后整源返回 body_too_large，防止无界报告；目录链接/未知文件名继续按既有忽略规则，不借故扩大扫描范围。

有局部错误的来源仍返回已确认候选，但不返回该来源本次未确认的历史缺失项；已确认候选可保留其数据库索引状态。严格 discover 接口对任何局部错误报错；生产索引和恢复命令的来源重发现改用同一报告枚举中的已确认候选，仍要求明确匹配原 source_id，并沿用精确 CLI/平台版本、只读日志安全句柄、身份/归属与凭据检测，不能用路径哈希反解任意文件。请求目标未确认时返回 not_found，根失败仍原错误。前端逐项显示工具、错误码及不透明目录项标识，多个同源错误不合并为假成功，重新发现沿用 I351。内部测试目录的逐文件枚举仍保持 I351 整源边界，真实权限/跨平台联合另行验收；无迁移/依赖或原生写入。

前端刷新与首次读取都消费 report；无失败时保持原成功/空结果语义，有失败时显示来源和错误码、重新发现入口，并说明仅展示本次成功发现来源。已有成功候选仍可逐文件索引；来源全部失败或成功来源无候选时不能显示“尚未发现会话日志”的完整空结论。加载/IPC 整体失败期间保留上次成功结果并禁用索引，旧响应沿用现有代次失效规则。原 `session_discover` 保留严格接口兼容，任一来源失败仍返回错误，不能静默丢失故障信息。只读取文件元信息，不扫描正文，不新增依赖/迁移或扩大原生来源兼容门禁；同一来源内部的逐文件故障细分另行推进。

会话列表读取按 I230 独立管理首次读取、查询、分页和失败状态，不依赖其他后台任务的忙碌标记；同一时刻通过同步门禁阻止重复提交。首次加载与失败不显示成功空结果。新条件尚未成功时保留的旧列表明确标注上次成功结果，禁用选择、删除、详情及旧游标；显式重试使用原条件并同步筛选表单。分页失败保留已有结果、选择与原游标，重试仍使用已应用条件；追加按会话 ID 合并并更新重复记录，不推断全量数量或分页快照一致性。全局刷新使用最近请求条件且使旧回调失效，单独会话查询失败不将工作区误报为离线；导航会话 ID 与可见表单同步。卸载后的成功、错误和 finally 不得覆盖新实例；主区域 aria-busy 同步会话读取。

目录筛选候选按 I226 从整个会话索引独立查询，不从当前会话页推导。只读命令 `session_directories` 返回稳定 ID、代表路径和会话数量，支持文本子串检索及稳定 ID 键集分页；候选搜索不自动提交会话查询，用户明确选择后仍走 `session_search` 的目录 ID 精确匹配。

项目筛选候选按 I228 独立调用现有 `project_list`，不受项目管理页的搜索及已加载页影响。文本按名称或目录的 SQLite lower/instr 字面子串过滤，与可选项目 ID 精确条件取交集；候选按 name/id 的现有 offset 分页加载，追加按 ID 去重，重查可刷新并发变化。选择器展示名称、目录及 ID，已选项在候选搜索无结果时保留；失败、断线、卸载及旧响应不隐式改变会话项目条件。选择后仍需明确提交会话查询；候选不包含已删除或未保存项目，不回写历史会话归属。

会话分组按 I227 仅覆盖当前筛选已加载结果，分页追加后更新，不报告全索引分组总数。会话读取通过 LEFT JOIN 返回 `projectName`（当前关联项目名称或 null），名称独立于项目列表的搜索和分页；不重算已索引项目归属。项目、目录 ID、历史路径及未知身份使用不同键空间，同名项目保留各自 ID，同目录 ID 使用确定的代表路径。按开始时间的 UTC 日期倒序，缺失或无效时间置后；组内沿用查询顺序。名称在读取时取得，跨分页不承诺同一数据库快照，项目改名需重新查询已加载会话。稳定身份以文本供用户区分，标题可访问 ID 不含原始路径。

删除确认前，预览会展示本次实际命中的会话、消息和源文件索引数量，并返回绑定删除范围的 SHA-256 摘要。执行请求携带该摘要；后端在 SQLite 删除事务内重新计算并比较，若确认后索引范围变化则返回冲突，事务不删除索引。当前实现只删除 SQLite 会话及消息索引；选择源文件范围时同时重置对应索引游标，不删除原始日志、`config/sessions/` 缓存、`request_logs` 用量或用量去重映射。重扫可以重新生成索引，因此源文件范围的删除不是原始会话的永久删除。操作 ID 幂等，索引变更与操作终态同事务提交，不存在文件、会话、索引三阶段发布。原始文件和缓存是否支持删除、部分失败/恢复提示及统计删除的产品范围仍由 D14 决议；历史用量不因会话索引删除级联清除。

I109（会话单事件与下载出口凭据核对，2026-10-18，实施责任：Agent Dock 开发，S6/S7，实施合同）：Markdown 下载命令保留原 DTO 和文件格式，限定主窗口并在 Application Service 中使用 I33 的凭据锁、当前凭据/认证语法检查和返回前复核。单事件复制新增主窗口 `session_copy_event`，只接收会话 UUID 和消息 UUID；Repository 使用两者联合查询一条当前索引事件，不接受前端正文，也不加载完整会话。正文存在时复制正文（包括空字符串），否则复制脱敏元数据 JSON；图片不读取 URL 或文件。返回复用内容/字节数/哈希产物，超过 16 MiB 拒绝、不截断；Markdown 下载沿用完整导出范围，不受复制大小上限影响。索引后新增凭据命中、密钥链不可读、返回前凭据变化、消息归属错误或失效均明确失败，不回退到前端已加载正文；前端复用 I108 的重复点击/过期回调保护，成功写剪贴板或生成下载后才提示。既有脱敏元数据中的精确 JSON 字符串值 `"<redacted>"` 是安全占位值，语法检查可忽略；实际受管凭据始终先匹配原始字节，带前后缀、转义或其他内容不适用此例外。新出口不扩展未知凭据识别保证、工具轮次契约或真实桌面验收范围。

I109 实施结果：单事件复制已从前端直接正文改为类型化 UUID 请求，后端联合查询当前事件并执行凭据检查；下载服务同样持凭据锁并在返回前复核。原下载 DTO/文件格式、空正文语义和脱敏结构保留，失败不回退前端旧正文。共享内容检查器只对精确双引号脱敏值及其有效结束边界放行语法扫描，已知秘密始终先检查原字节；新增边界测试覆盖前后缀、转义、相邻真实认证字段及秘密与占位符重合。会话相关回归和共享导出安全回归通过，真实 Windows 三工具隔离日志经新下载服务成功导出；浏览器替身检查单事件/下载内容、错误无输出、互斥、防双击和离开后的晚到结果通过。首次凭据复核测试按一条库存断言，实际夹具有两条，已按完整库存修正并重跑。当前下载仍以内存完整构建/扫描产物，大内容任务耗时及可取消进度、真实 Tauri/系统剪贴板/下载保存与跨平台仍待完成或验证；S6/S7 保持未完成。I108 关于旧单事件/下载出口缺少新凭据保证的描述只代表当时阶段，由本条实现补齐。见[会话复制与下载出口安全](验证/2026-10-18-会话复制与下载出口安全.txt)。

I110（会话 Markdown 导出进度与取消，2026-10-18，实施责任：Agent Dock 开发，S6，实施合同）：使用既有 `operations` 和 `task_cancel/operation_status`，新增主窗口 `session_export_markdown_task`，输入操作 UUID v4 与会话 UUID；仍返回内存产物及匹配操作 ID，不将正文写入操作记录、暂存文件或导出历史。沿用已有导出使用的 sync 操作分类，所有者固定 session，cursor.action 固定 session_markdown_export。操作 ID 只登记一次，重复/冲突拒绝、不重放下载；完成表示安全检查及产物生成完成，不表示系统已保存文件。进度表示读取及渲染的逻辑工作单元，最后一个单元为完整安全扫描/凭据复核，不能把它显示为字节扫描百分比。每32个事件及阶段边界检查取消，取消与完成收据同事务仲裁；取消获胜不返回产物，终态不接受取消。SQLite整快照读取、单事件编码和凭据扫描内部不能强制打断，提示等待当前安全边界，不承诺即时取消。启动时将遗留运行任务记为失败/已取消，不自动重建或重新下载。前端保留原请求ID查询状态、错误独立显示，收到ID不符或请求已过期的结果不创建下载；离开页面不假装后端停止。旧安全导出接口保留兼容。I109测得的17MiB长字母串扫描耗时以等价正则简化处理：认证字段识别使用必要字段子串，去掉非锚定匹配前多余的可选前缀，不放宽拒绝范围；保持既有认证语法和编码/占位边界回归。

I110 实施结果：新类型化任务命令、Application 编排、既有 operations 的专属 Repository、启动中断归类与前端真实 shadcn/ui 进度/取消卡已接通，无迁移或正文持久化。凭据锁覆盖最终收据，取消/失败不返回产物；前端防重复取消、旧状态倒退、错归属/错结果ID和过期下载。新增5项任务测试、90项会话相关及11项共享安全测试通过；真实Windows Codex 0.162.1随机隔离两轮会话的新任务生成167118字节，进度32/32、完成且不可取消，与原安全导出哈希一致。浏览器显式API/下载替身的取消/查询错误/旧交互回归和四种主题/宽度、前端构建及格式检查通过。等价正则简化后同一17MiB人工长行debug测试由82.22s降至3.18s，不作正式性能验收。完整SQLite快照和内存产物仍整体构建/扫描，不保证即时取消；真实Tauri输出/保存/退出联合链、非Windows和完整性能指标仍未验收，S6/S7不提升整项状态。见[会话导出进度与取消](验证/2026-10-18-会话导出进度与取消.txt)。

I111（会话详情异步请求归属，2026-10-19，实施责任：Agent Dock 开发，S5/S8，实施合同）：恢复命令核实/复制与消息分页各自同步阻止重复点击；切换会话或卸载使旧请求失效，旧成功、错误及 finally 均不得更新新会话、复制旧命令、提示或释放新请求的忙碌状态。恢复回执须匹配请求会话与当前工具；再次复制须重新调用原恢复服务核实当前 CLI 来源/版本，不直接复用旧命令。剪贴板调用前核对请求仍有效，已开始的系统剪贴板调用无法撤回，离开后不补发成功提示。消息分页同时绑定当前搜索/类型筛选及游标代次，筛选变动或重读详情使旧页失效，不能追加到新结果；搜索请求卸载后同样无提示/状态副作用。不改变后端 CLI 支持范围、恢复命令生成契约、索引或删除范围。本条是实施合同，结果及证据另记。

I111 实施结果：`src/components/session-viewer.tsx` 已按恢复/消息分页分别登记同步busy和请求代次，搜索清理同时失效正在返回的查询；会话切换清除旧恢复卡和页码。恢复回执会话/工具不符时拒绝复制，再次复制重新走既有后端CLI核实；已开始的剪贴板完成不在离开后补提示。修复前浏览器确定复现重复请求，修复后11组生命周期检查、既有输出与进度取消回归及前端构建通过。API/剪贴板为明确替身，没有新增后端/CLI或真实Tauri验收结论。S5/S8保持未完成；见[会话详情异步归属](验证/2026-10-19-会话详情异步归属.txt)。

### 13.3 用量与费用计算

I388 Chat/Responses入站→Gemini上游采用原生归一化：普通输入=总prompt减缓存读（两者已知），内部输出仍沿I367/I368候选数，缓存创建与费用未知。客户端总输出仅候选+thoughts均知时求和并保留reasoning细分，tool提示非零/缺失时不投影原生total；这些客户端字段不得反向覆盖内部统计。终帧替换中间快照，EOF前全部用量未知。完整合同和原生/专用兼容边界见§11.3、§20.2 I388与[Gemini上游独立计量](验证/2026-11-11-Gemini上游独立计量.txt)。

I387 Chat入站→Responses上游JSON/SSE由原生ResponsesUsageObserver独立提供实际模型、普通输入/缓存读/最终输出和定价资格，Chat客户端usage单独保留总输入、缓存读和reasoning子集，total缺失不补造。普通10/读2/写0/输出4的固定价格样例42纳美元；EOF前最终输出未知，额外计费/service_tier保留费用不支持，缺缓存不补0。限定替代§11.3 I182历史“该路径继续使用Chat用量观察器”的计量实现，原I182内容/终态支持保持，详见§11.3、§20.2 I387及[Responses上游独立计量](验证/2026-11-11-Responses上游独立计量.txt)。

I386 Chat/Responses入站到Messages上游使用原生MessagesObserver作为内部计量来源，明确普通输入、缓存读、缓存写和最终输出，客户端投影不反向覆盖日志。总prompt仅在三类输入齐备时求和，TTL/额外计费限制保留，EOF前输出未知；缺用量与零不同。完整合同及对I362历史费用边界的限定替代见§11.3、§20.2 I386；不授予其他协议或正式工具资格。

I372 Gemini→Messages SSE 使用 MessagesObserver 的独立普通输入、缓存读、缓存写和最终输出快照；最终计量不从 Gemini 转换字段反推，也不将 message_start 的输出下界当作最终输出。完整 EOF、参数/终态/重建JSON和终帧预算全部通过前各类用量保持未知。累计修正不求和，缺失不补零；只有普通输入/缓存读写全部已知时才投影 promptTokenCount，输出及总数按已知类别投影。TTL/非标准服务等级的定价资格保留在原生观察器，不因重建JSON移除字段而变成可定价。终帧发送失败时保留已验证用量，但请求归属仍为 unknown/cancelled；坏尾/格式/超限清空用量。详见§11.3 I372及交付证据，不授予真实账号/SDK/CLI或正式工具资格。

I371 Gemini→Responses SSE 的内部计量来自 ResponsesUsageObserver，保留实际模型和定价资格；转换后的 Gemini 字段不回填日志。真实 EOF、完整生命周期/最终快照、参数、终态和输出预算全部验证前，原生用量保持未知；缺值不补零，非零 reasoning 拒绝，未知推理细分省略 candidatesTokenCount。显式输入12、缓存读2、输出4归一为普通输入10、缓存读2、输出4、缓存写0；费用仍按既有价格快照规则。坏尾/格式/超限清空用量，终帧发送失败保留已完整验证计量且请求归属仍为 unknown/cancelled。验证见[Gemini 到 Responses SSE 路由](验证/2026-10-30-Gemini到Responses-SSE路由.txt)；不扩大 Messages 流式、正式工具或账号资格。

I370 Gemini→Chat SSE 的内部计量来自原生 ChatUsageObserver，保留实际模型及定价资格；转换后的 Gemini 计数字段不回填日志。成功 EOF、完整参数/终态/用量和输出帧预算全部通过前，输入/缓存/输出保持未知；同一原始 usage 可幂等重复，原始细分变化即使归一化计数相同也拒绝。缺 usage 不补零，推理细分缺失省略 candidatesTokenCount，非零推理拒绝；未知费用沿既有价格快照规则。终帧发送失败可保留已完整验证的计量，但请求归属仍为 unknown/cancelled；坏尾/超限/不支持格式清空用量。详见§11.3 I370及本轮交付证据，不扩大 Responses/Messages 流式范围。

I369 Gemini 入站跨协议 JSON 使用上游 Chat/Responses/Messages 原生观察器的独立计量，转换后的 Gemini 字段只再做格式验证，不覆盖原生输入/缓存拆分。Chat/Responses 的 prompt 为原生总输入；Messages 只有普通输入、缓存读和缓存写全部已知时才投影总 prompt。缺用量不补零；隐藏推理非零或未知额外输出类别拒绝，推理细分缺失时省略 candidatesTokenCount，日志仍保留原生 output。费用继续由原生计量及既有价格快照规则决定，不因字段转换假定已计价。详见§11.3 I369及交付记录。

I367 Gemini Native 原生 JSON 独立计量见§11.3：prompt 总数仅在显式缓存读可减时得到普通输入；缺 usage/缓存类别不补零，缓存创建始终未知。显式总数至少覆盖已知组成项，prompt/candidates/thoughts/tool-use 全部齐备时必须等于其和；非零思考/工具提示原生保留，费用始终 unsupported_pricing。安全拦截保持原生200正文但日志记失败，超时/取消/中断继续未知；不把这些样本或缺失类别计为零费用。

I368 原生 Gemini SSE 沿用上述计量，但只在完整 EOF 后采用终帧快照，中间累计值不相加；终帧缺失 usage 或类别时不从中间值补齐。缺终态、坏尾、超限、超时、取消/停服均不提交部分用量；原生明确拦截在合法终态发布后记 HTTP200/upstream_rejected。终帧已验证、发送阶段失败时保留已验证的计量，成功归属仍为 unknown/cancelled；费用始终未知。

I365 Messages→Gemini 非流式计量见§11.3：普通输入只从显式总 prompt 减显式缓存读计算，缓存创建及费用保持未知；拒绝额外思考/工具提示类别，不扩大其他 Gemini 入站/流式计价口径。

I362 原生 Messages 入站直接采用§11.3 的 Anthropic 独立计量，不经过 Chat 用量字段改名：普通输入与缓存读写分开，message_delta 非空累计值只更新而不相加，未知类别不补零，未完整结束或最终缺少输出用量时保持未知。TTL/其他额外计费类别标记 unsupported_pricing；此决议不改变既有 Chat/Responses/Gemini 适配器的费用口径或授予它们未核实的缓存映射。

统计字段：请求次数、成功次数、输入 Token、输出 Token、缓存读取 Token、缓存写入 Token、首字节耗时、总耗时、Provider、请求模型、实际模型和费用。

费用使用整数纳美元保存：

```text
cost_nano_usd INTEGER
```

价格使用第 5.3.3、5.3.4 节的 Provider 覆盖价和默认价，统一以每百万 Token 的纳美元表示。输入、输出、缓存读取、缓存写入按互不重叠的 Token 数量计算；适配器先将上游“输入已包含缓存”等差异归一化，累计用量转成增量，避免同一 Token 反复计价。

单次尝试费用先累加四类 `token_count × price_per_million_nano_usd`，最后除以 `1_000_000`，以纳美元为单位四舍五入一次。Rust 使用受检查的 `i128` 中间值，再校验转换为 SQLite 的 `INTEGER`；价格快照随尝试保存，后续价格更新不自动改变历史账目。任一实际计费类别的用量或所需单价缺失时标记未计价，不能用 `NULL` 参与计算后按零补齐；只有可以确认未产生计费用量时才标记 `not_billable`。

路由与会话用量统一写入 `request_logs`，通过 `usage_dedup` 完成重扫、分支和跨来源去重。统计读取互不重叠的在线明细与 `usage_daily_rollups`；逻辑请求次数只统计最终尝试，费用包含所有实际消耗的尝试。会话列表的 Token 合计只是展示缓存，不再额外加入费用总量。无可靠跨来源标识时分开展示来源，未知用量尝试数、未计价数量与已知合计一并显示。

会话日志计价只使用已核实的同轮请求模型对应的默认模型价，不推断 Provider 归属，也不应用 Provider 覆盖价。首次索引在同一 SQLite 事务内保存价格版本快照和金额；同一语义请求的累计用量更新只按原快照重算。缺少请求模型、任一必需 Token 类别或价格时保持未计价；旧记录没有可解析的价格快照时不在重扫时按当前价格追溯补算。

失败率为已知失败终态逻辑请求数除以 `outcome_sample_count`，分母为零时显示无有效样本。输出速率定义为已知输出 Token ÷ 完整请求耗时秒数；逻辑请求的输出 Token 累加其全部上游尝试，但只要任一尝试缺少输出用量，该请求就不计入速率样本。该样本归属最终尝试的 UTC 日期、工具、数据源、Provider、请求模型、实际模型和计价模型，完整耗时取最终尝试记录的逻辑请求总耗时；这样重试和跨 Provider 故障转移不会因归档前后改变样本或计时口径。缓存命中率定义为 `cache_read_tokens / (input_tokens + cache_read_tokens)`，分母为零或任一所需字段未知时显示未知。v1 冻结所有统计使用 UTC 日边界，界面显示时区只影响时间格式，不改变 `usage_date`；若需求后续要求用户本地日边界，必须保留原始请求明细并按目标时区重新聚合，不能在现有 UTC 汇总上直接改日期。日汇总只保留已定义维度，不能以汇总数据推断已删除的逐请求速度或分位数。

## 14. Tauri 命令与前端通信

### 14.1 命令分组

```text
app_initialize
app_get_paths
app_get_runtime_status

provider_list
provider_create
provider_update
provider_delete
provider_switch
operation_status
provider_import_live
provider_test_connection
provider_preset_list
provider_preset_apply
provider_preset_update_preview
provider_preset_update

tool_detect
tool_read_config
tool_get_binding
tool_set_mode

routing_get_config
routing_update_config
routing_start
routing_stop
routing_get_status
routing_switch_provider
routing_get_health
routing_reset_circuit
routing_get_logs

mcp_list
mcp_import
mcp_save
mcp_sync
mcp_set_enabled

prompt_list
prompt_save
prompt_sync

skill_search
skill_source_resolve
skill_github_directories
skill_github_directories_cancel
skill_install
skill_update
skill_sync

session_index
session_search
session_get
session_export_markdown
session_delete

usage_summary
usage_details
usage_request_detail
pricing_get
pricing_update

settings_get
settings_update
backup_list
backup_create
backup_restore

project_list
project_save
project_apply
sync_preview
sync_execute
sync_merge_review
sync_execute_v2
sync_execution_status
sync_execution_pending
sync_execution_resume
sync_execution_abandon
sync_status
export_snapshot
import_snapshot
task_cancel
quota_get
quota_refresh
quota_refresh_status
quota_refresh_latest
cli_list
cli_check_update
cli_check_latest
cli_cancel_check
cli_batch_review
cli_batch_start
cli_batch_status
cli_batch_list
cli_batch_cancel
cli_install
cli_update
account_authenticate
account_refresh
```

上述名称是 v1 命令目录。命令名、参数、返回值和错误语义必须在 `src/api.ts` 与对应 Rust Command 中一一存在；未支持的外部能力也必须返回明确的 `unsupported_version` 或 `not_found`，不能以省略命令或模拟成功代替。

Command 层只做参数校验、服务调用和错误序列化。业务规则放在 Application Service。所有新增 Command 都必须在 Tauri handler 注册列表中注册，并在前端提供类型化 API 封装。

每个命令在实现前定义：所属需求编号、输入类型与校验、返回类型、稳定错误码与脱敏消息、实际发布状态、重试／幂等语义以及权限和取消边界。Rust `snake_case` 与前端命名通过显式序列化映射保持一致，不能依赖未声明的字段名猜测。配置写入输入含调用方生成的 `operation_id`、期望工具 `revision`、可选的目标文件快照哈希和目标资源版本；后端返回第 9.5 节定义的状态、各目标实际哈希、当前 revision、需要重启提示和未确认的运行时状态。错误不得将局部文件发布伪装为普通失败，不直接向前端暴露底层异常。

### 14.2 事件定义

任务进度、操作结果和持续状态通过以下事件推送：

```text
provider-switched
config-write-progress
routing-status
provider-health-changed
skill-install-progress
session-index-progress
backup-progress
```

长任务事件包含 `operation_id`、阶段、完成状态、可重试性和稳定错误码；进度在总量可知时提供。文件操作结果按工具及目标返回发布状态与经核实的哈希，不包含完整配置文本。持续状态事件包含对象标识、来源（数据库、文件或运行时）、状态、更新时间和单调递增 revision，不要求虚构任务进度。事件不携带 API Key、Token、密钥链内容或完整请求正文；目标路径在不需要展示时只给工具及文件类别，日志不输出绝对个人目录。

启动长任务先返回可关联任务 ID，事件载荷与 `operation_status(operation_id)` 查询使用同一标识；明确已提交、未发布、已回滚、冲突、需要恢复和清理待完成状态，页面重新进入可查询实际状态，不能只依靠已错过的事件。配置锁等待、准备和发布阶段均不能通过关闭页面取消持久化操作；尚未登记 pending 的纯计算可取消。工具切换 UI 分开显示数据库期望、工具文件读回状态、外部漂移／恢复状态、目标重启要求和运行时确认状态，只有契约支持的运行时证据可显示“已生效”。

### 14.3 前端状态管理

Zustand Store 按领域划分：

```text
appStore
providerStore
toolStore
routingStore
mcpStore
promptStore
skillStore
sessionStore
usageStore
```

编辑草稿与后端已保存数据分开。离开页面前检查草稿是否有未保存的修改。列表按工具和筛选条件缓存，长列表使用虚拟滚动。配置投影相关 Store 按来源存储 `desiredRevision`、`actualFileHash`、`syncStatus`、`restartRequired` 和 `runtimeStatus`；收到旧 revision 事件时丢弃，窗口恢复焦点时通过状态命令重新读取权威状态。写入 pending、冲突、外部漂移或恢复错误期间禁止把缓存的旧成功状态显示为当前生效。

### 14.4 前端工程方案

#### 14.4.1 技术栈与职责边界

前端采用 React 19、TypeScript、Vite、Tailwind CSS 4、Zustand 和 Lucide React，页面路由使用 React Router。基础组件按需采用 shadcn/ui 的组件组织方式，组件代码纳入仓库并按项目主题调整，不依赖运行时远程资源。依赖版本由项目锁文件统一管理。

前端样式统一使用 Tailwind CSS 4（`tailwindcss`），页面和组件的布局、颜色、字号、间距、响应式样式及交互状态全部通过 `className` 组合 Tailwind 原子类及变体实现。尽量不定义自定义类，业务页面和组件不新增语义化 CSS 类名，不使用 `@apply` 或自定义 `@utility` 封装样式。重复样式优先通过 React 组件或 shadcn/ui 组件变体复用原子类组合，不因类名较长而抽取自定义 CSS 类；全局样式仅保留第 14.4.3 节限定的基础规则。

前端职责限定为页面展示、输入校验、草稿管理、交互状态和 Tauri API 调用。文件、数据库、系统密钥链、进程及路由服务能力只能通过 `src/api.ts` 中的类型化 API 与 Tauri Command 通信。组件不直接调用 `invoke`。API Key 或 OAuth Token 不写入全局 Store、浏览器持久化、错误提示或日志；用户编辑凭据时仅短暂保存在表单局部状态，提交后清空输入。复制凭据由用户显式触发，按需读取并写入剪贴板，不缓存凭据正文。

#### 14.4.2 目录与模块组织

前端目录按功能边界组织：

```text
src/
├── app/                 # 应用外壳、导航、全局提示和路由
├── pages/               # 概览、工具、Provider、路由等页面入口
├── features/            # provider、mcp、prompt、skills 等业务组件
├── components/ui/       # 按需纳入并主题化的基础交互组件
├── api.ts               # Tauri invoke 封装、前后端数据类型
├── store.ts             # Zustand 状态与跨页面草稿状态
├── styles.css           # Tailwind 入口、主题变量和浏览器重置
└── main.tsx             # React 应用启动
```

页面组件负责组合视图和触发操作；`features/` 组件负责可复用的业务表单、列表和详情；`api.ts` 负责命令名、参数和返回类型。Store 按业务领域组织，只保存需要跨组件共享的状态；简单页面状态保留在组件内，页面只依赖对应业务模块的状态。

#### 14.4.3 布局、主题与可访问性

界面采用桌面优先的工作台布局：固定侧边栏承载主导航，顶部区域显示页面标题、当前工具和主要操作，内容区按任务组织表格、筛选、详情和编辑表单。列表页支持搜索、筛选、排序、空状态和加载/错误状态；编辑页区分已保存数据与草稿，并在关闭、切换页面或切换工具时保护未保存内容。窄窗口下侧边栏折叠为可操作的导航面板，表格转为可横向滚动或紧凑列表，不隐藏关键操作。

样式遵循需求文档中的 Tailwind 工具类与 shadcn/ui 变体约束。全局 CSS 只管理 Tailwind 导入、字体、滚动条、主题变量和必要重置；颜色、边框、间距及状态语义由统一令牌表达。暗色、浅色和系统主题共享相同组件结构。图标使用 Lucide React；图标按钮提供可访问名称和悬停提示，表单控件关联标签，界面使用语义化标题、导航和主内容区域。键盘操作必须可达，焦点样式使用 `focus-visible` 且保持清晰；普通文字与背景满足 WCAG AA 4.5:1 对比度，组件边界和状态指示至少达到 3:1。动效不得妨碍操作，并遵循减少动态效果偏好。

Tauri 的生产配置必须使用非空 CSP，默认只允许本地打包资源、Tauri IPC 和明确声明的外部打开动作；不得以 `csp: null` 交付。会话正文、Prompt、MCP 描述和 Skill 文档均按不可信文本处理，Markdown 展示使用 AST 或 React 文本节点，不使用未审查的 `dangerouslySetInnerHTML`。外部链接通过受控 opener 命令打开，前端不直接拼接可执行协议。

#### 14.4.4 交互反馈与实施顺序

涉及配置修改的操作统一呈现校验、保存中、成功和失败状态；破坏性操作确认目标对象；Provider 切换展示关键差异；敏感字段默认掩码且不得进入错误提示、事件或普通日志。长任务订阅 Tauri 事件，以任务 ID 区分进度并在页面卸载时解除监听；可取消任务提供明确取消入口。已加载数据的展示筛选在前端完成；数据库范围的会话搜索通过 `session_search` 执行。明确每个搜索的提交／输入触发时机、结果范围与取消或过期结果处理，不把数据库搜索误作纯界面行为。

前端实现按页面纵向交付：先按第 14.4.5 节使用 TypeUI MCP 确定应用外壳、主题和代表性页面，再完成概览、工具和 Provider，逐步接入路由、MCP、Prompt、Skills、项目、会话、用量和设置。每个页面先确定数据类型和 Command，再获取适用的界面设计指导，完成加载/空/错误/成功状态、表单校验及敏感信息处理，最后执行必要的交互验证。长会话和大数据列表使用虚拟滚动；普通规模列表优先保持简单实现，不提前引入复杂缓存或组件抽象。

#### 14.4.5 TypeUI MCP 界面开发流程

TypeUI MCP 用于开发阶段的布局、视觉层级和交互设计指导。新增页面、应用外壳、基础交互组件或明显调整布局、主题时，应在编写界面代码前调用；纯业务逻辑、接口接线、文案及小范围样式修复沿用已有设计，无需重复生成。TypeUI 不作为应用运行时依赖，不写入 Agent Dock 的业务 MCP 配置，也不改变 React、Tailwind CSS、shadcn/ui 和 Tauri 的职责边界。

实施流程如下：

1. **明确页面约束。** 先读取相关需求、现有组件、主题令牌和前后端契约。向 TypeUI 描述桌面工作台、参考 cc-switch 的信息密度、中文界面、明暗主题、窄窗口适配和实际数据状态，并明确使用现有技术栈与组件、全部使用 Tailwind 原子类及变体、不新增自定义 CSS 类，避免生成脱离业务的展示页。
2. **检查访问并准备规范。** 首次使用或访问失败后调用 `typeui_check_access`，区分连接、登录、额度和所需能力是否可用，不能仅凭 MCP 已连接认定生成能力可用。通过 `typeui_setup_workflow` 获取当前账户配置的初始化要求；需要安装 fundamentals 时，按返回指引仅在项目内安装并阅读相关 `SKILL.md`，不使用全局安装，不覆盖已有项目规则。初始化前先检查已有安装与设计规范，避免重复设置。
3. **统一设计基准。** 优先复用项目已有 TypeUI 设计规范；需要选取设计规范时，先通过 `typeui_list_workspace_design_systems` 或 `typeui_list_design_systems` 查询，并按对应工具返回的标识和指引准备。布局以第 14.4.3 节为准，颜色、字号、间距、圆角和交互状态映射到现有主题令牌；后续页面复用同一基准，不逐页重新选择风格，不因模板建议升级依赖或引入平行组件库。
4. **按改动规模获取指导。** 单个侧边栏、表格、表单或弹窗可调用 `typeui_get_section_prompt`；完整页面或应用外壳使用 `typeui_start_ui_generation`，再通过 `typeui_get_next_section` 按节实施。初始化若已返回生成任务，应复用该任务。分节流程按实际配置完成 fundamentals 检查后，通过 `typeui_report_section_cleanup` 如实提交结果，最后调用 `typeui_finalize_ui_generation`；未完成的检查不得报告通过。
5. **融入现有实现。** 先落地应用外壳与一个代表性 Provider 页面，覆盖列表、搜索筛选、编辑表单和确认弹窗，再复用到其他页面。优先修改已有组件，样式遵循第 14.4.1、14.4.3 节；TypeUI 建议不能新增未定义的 Command、业务状态或模拟成功结果。已有页面按当前任务逐步优化，不为接入 TypeUI 整体重写。
6. **记录交付证据。** 涉及界面改动时，在实际页面检查明暗主题、正常和窄窗口、键盘操作以及加载/空/错误/成功状态，并核对草稿保护与实际保存结果。在现有交付记录中按需求编号记录所用设计规范、调用范围、适用的生成任务 ID、实际修改和验证结果；未执行的验证明确标记，不以 TypeUI 流程结束代替功能验收。

TypeUI 不可用、额度不足或所需能力不可用时，记录具体原因，复用现有主题和组件继续完成已授权开发，并在交付记录中标明未取得的设计指导；不宣称已使用 TypeUI 或已完成其检查。

## 15. 页面与交互规范

主导航：概览、工具、Provider、路由、MCP、Prompt、Skills、会话、用量、项目、设置。

统一交互规则：

- 删除操作二次确认。
- Provider 切换前显示地址、模型、协议和模式差异。
- API Key 默认掩码，复制操作需要明确按钮。
- 配置写入显示成功、失败和恢复提示。
- 检测到外部文件修改时提示重新加载。
- 长任务显示阶段与进度；总量未知时显示进行中状态。可安全取消的阶段提供取消入口，原子提交阶段不强行中断。
- 路由页面显示监听地址、端口、运行状态、当前 Provider 和失败策略。
- 页面和组件只使用 Tailwind CSS 原子类及变体；shadcn/ui 组件变体通过组合这些原子类实现，不自定义 CSS 类名，不使用 `@apply` 或自定义 `@utility`。

## 16. 实施计划

以下按依赖顺序列出实施模块，各模块均纳入开发范围。

### 16.0 实施前置门禁（阶段 0）

在任何会改写外部工具文件、发送上游请求、保存敏感恢复点或执行凭据操作前，先完成以下工作并形成可审查记录：

- 建立 D01～D17 决议台账，补齐工具版本、配置路径、协议字段、路由入口、文件锁、重试、凭据和备份加密的来源证据；未核实项标记为 `unverified`。
- 为每个允许写入的工具建立版本化契约和固定夹具，覆盖读取、字段补丁、未知字段保留、格式损坏、外部修改和重启恢复；协议适配器覆盖四种协议的请求、响应、流式事件和拒绝边界。
- 完成威胁模型和安全基线评审，至少确认回环路由认证、浏览器来源拒绝、密钥链不可用、敏感文件加密备份、CSP 和不可信文本渲染边界。
- 运行迁移、密钥链、备份信封、路由认证和 FTS5 能力的最小验证；验证失败时保留只读／不支持行为，不以模拟成功放行写入。

阶段 0 的验收标准：每项写入能力均有契约版本、来源证据、输入／输出夹具、失败错误码和回滚测试；D03、D04、D07、D08、D09、D10、D16 对应能力未核实前，相关功能只能只读发现或返回稳定的不支持错误。按 I59 可对证据齐备的工具/平台/精确版本/认证子范围单独解除门禁，未决的其他子范围和整体阶段 0 不随之完成。

### 16.1 基础设施

实现：

- Tauri 2、React、TypeScript 和 Vite 初始化。
- 程序目录解析和 `config` 目录创建。
- SQLite 连接、迁移、备份和错误模型。
- 密钥链封装。
- 日志脱敏。
- 原子文件写入器。
- Provider、Tool、Credential 基础类型。

验收：程序能启动，目录不可写时给出明确提示，数据库迁移可重复执行，数据库备份可恢复。

### 16.2 Provider 与配置管理

实现：

- Claude Code、Claude Desktop、Codex、Gemini CLI、Grok Build、OpenCode、OpenClaw、Hermes、Pi 和 MiniMax Code 配置适配器。
- Provider CRUD、预设和自定义 Provider。
- 多账号 Provider 的凭据隔离、OAuth 刷新及官方订阅账号的路由资格检查。
- Direct、Routing、Aggregation 模式切换；在原生工具契约未核实时先提交 Agent Dock 内部绑定，并返回 `committed_pending_native_projection`，不得把内部状态当作原生文件已生效。
- 首次写入备份、原子写入和冲突检测。
- 基础工具和设置页面。

验收：能够发现配置文件、导入当前配置、新增 Provider、切换 Provider；切换后非 Provider 配置不丢失；写入失败不破坏原文件。

### 16.3 资源同步与项目配置

实现：

- MCP 导入、编辑、按工具启用和同步。
- Prompt 编辑、外部内容回收和同步。
- Skills 安装、更新、哈希和增量复制。
- 项目快照和切换。

### 16.4 本地路由与模型聚合

实现：

- Axum 本地路由服务。
- Anthropic、OpenAI Chat、OpenAI Responses、Gemini Native 协议转换。
- 路由接管、恢复和退出。
- 故障转移、健康检查和熔断。
- 请求日志和模型聚合。

### 16.5 会话管理与用量统计

实现：

- Claude Code、Codex、Gemini CLI 会话扫描。
- 增量索引和全文搜索。
- Token、耗时、失败率和费用统计。
- Markdown 导出、恢复命令和批量删除。
- 自定义模型价格。

### 16.6 跨平台适配、云同步与 CLI 管理

WebDAV 产品写入边界（I44）：在 I30～I43 完整白名单、预览/导出审查、私有归档与真实导入基础上，仅通过 webdav_upload_start/resume 开放确认上传，不提供任意对象/原始字节 PUT。全部前置检查和请求字段、失败/取消/恢复结果按 §20.2 I44 执行，专用状态和 /sync/upload 展示真实收据。该开放不授予 S3/自动双向/清理能力，也不改变工具原生写入和路由生产门禁。


WebDAV 传输合同（I27）：只读连接检查使用显式确认、目标 revision 和 operation ID，读取已登记目标及本机密钥链，发送 `Depth: 0` 的 `PROPFIND`，请求仅包含 `resourcetype` 和 `getetag`；只接受有界 UTF-8、DAV 命名空间的 207 Multi-Status，必须有唯一匹配目标目录的成功 collection 属性，拒绝 DTD、外部实体、非同源 href、重定向及超限 XML。检查通过仅表示目录可读取，不表示可上传或完整同步成功。检查操作持久化在 operations(sync)，仅保存目标 ID、revision、耗时、稳定错误码和检查结果；安全取消不修改远端，启动将中断的只读检查标为失败以解除目标占用。每次 HTTP 请求前重新解析 DNS（5 秒上限），全部地址都必须满足公网策略，并将该组地址固定给禁用系统代理、禁用重定向的 reqwest Client；仅复用主机、端口和地址集合相同的有界客户端缓存。完整请求 30 秒上限、连接 10 秒上限；取消覆盖解析、发送及流读取，操作最多 4 个并行。PROPFIND 响应上限 1 MiB，快照 GET/PUT 上限 64 MiB，索引上限 1 MiB。认证 Header 标为 sensitive，不记录底层 HTTP 错误、响应正文或 URL。

底层 WebDAV 对象名固定为 `agent-dock.snapshot.<UUID>.adsn.zip` 与 `agent-dock.index.json`，均为目标目录内单个安全路径段。GET 同时返回独立的内容与 ETag；ETag 仅是远端版本标识，不作为 manifest 或归档哈希。PUT 必须带 `If-None-Match: *` 或预览所得强 ETag 的 `If-Match`；DELETE 必须带强 `If-Match`。412 为版本冲突、401/403 为 permission_denied，其余网络/状态失败为 upstream_unavailable；写请求一旦尝试发送而未取得可证明的拒绝或确认结果，则单独标记远端状态可能已改变，禁止无条件自动重试。低层方法及隔离 HTTP 验证可先完成，完整 ADSN/1 与生产同步编排完成前不向前端提供对象写入或完整 sync_execute；不得上传本地子集冒充完整云快照。

同步目标配置合同（I26）：每个目标以 `sync.target.<UUID>` 保存在 `settings`，包括非敏感 WebDAV／S3 配置、revision 和密钥链引用，不新建平行主存储。目标管理与远端传输是两个独立能力；登记成功不表示已连接或已同步。WebDAV 认证支持 none／basic／bearer，basic 用户名为非敏感账号标识，密码槽位为 password，bearer 槽位为 token；S3 保存区域、桶、相对前缀、端点、access key ID 和路径风格，secret_access_key 及可选 session_token 只进入密钥链。目标端点先仅接受无 userinfo／查询串／片段的 HTTPS，拒绝已知本机／私网 IP 和本机域名；该保存校验不是 DNS 或请求授权，网络层仍必须逐请求核对并固定解析结果，未完成前不发送网络请求。已有凭据时改变端点、认证方式或账号须先清空凭据。目标和凭据分别使用 revision CAS 与 operation ID；凭据使用一次性二进制输入、新引用前滚、回读核验及现有 sync 所有者 pending 表，启动／手动恢复保留旧值或完成已登记提交。删除先检查未终结同步引用，再原子删除目标并补偿清理密钥链；清理未完成的目标 ID 不允许重建。完整快照和 WebDAV 条件发布分别由 I30～I44 接入；产品读取/确认导入与确认上传使用专用主窗口命令。S3 官方 SDK 的读取/确认上传已由 I46～I48 补齐；通用 sync_preview 按 I49 开放只读身份预检，旧 sync_execute 仍返回稳定不支持；I52 的 sync_execute_v2 单独要求已下载来源、完整逐项选择与合并内容授权，执行可恢复的两端分阶段提交。I53 已接入未登记远端发布的父最终归档清理；删除传播、临时/未知文件和远端残留清理及真实外部环境验收仍待完成，不将局部通过计为 T3／T4 整项完成。

远端索引发布合同（I28）：`agent-dock.index.json` 使用 `ADIX/1` 单头索引，固定字段为 format、revision、publication_id、snapshot_id、manifest_sha256、archive_sha256、archive_size、published_at、previous_index_sha256；不携带账号、凭据、路径、正文或任意扩展字段。revision 为 1 起的有界整数，两个 ID 为 UUID v4，SHA-256 为小写 64 位十六进制，归档不超过 64 MiB；索引的内容哈希按固定结构字段顺序的紧凑 JSON 计算，JSON 输入拒绝重复/未知字段。首版无 previous_index_sha256，后续版必须指向预览索引的规范化内容哈希并递增 revision；ETag 仍独立保存，更新同时核对基线 ETag 与内容哈希。

发布前在 `operations(sync)` 登记不可变计划（目标/revision、基线索引及 ETag、下一索引、请求哈希），每次远端写入前持久化阶段。先以 `If-None-Match:*` 上传不可变归档，再以基线强 ETag 的 `If-Match`（首次创建为 `If-None-Match:*`）发布索引；索引是唯一可见提交点。恢复先重新 GET 索引：若等于拟发布索引，校验归档大小及 SHA-256 后确认完成；若仍等于原基线，核验已有同 ID 归档后继续条件提交；其余情况停止并保留冲突和孤立归档依据，不覆盖新索引。同 ID 归档内容不一致安全失败，不删除或替换。结果不明时转 recovery_required，不在同一次调用中盲目重发；启动只把中断记录标为待核验，不能据此宣称远端回滚或成功。完成前再次回读索引与归档；结果数据库提交失败仍保留原计划，下一次核验确认已发布结果。

取消仅在可取消的读阶段或两个写入之间生效；写阶段登记后不可强制取消，协调器让已登记 PUT 在固定超时内返回并保存收据，再检查安全边界。索引提交意图一旦登记，结果不明时不能用取消终态替代核验。取消/冲突后的归档保留且记录清理状态，不自动 DELETE，以免与其他设备的索引提交竞态。并发执行同一操作由数据库状态 CAS 和执行租约排斥，cancel_requested 不释放原执行者的租约；启动恢复后旧租约失效。进行中及待核验记录阻止目标/凭据修改。该模块为内部发布协调器，调用方必须先完成完整 ADSN/1、资源实体与秘密排除验证，并持久保存可重读归档；这些前置能力完成前不开放写入 IPC，也不使用本地子集作为云同步载荷。

同步归档持久化合同（I29）：新增固定 `config/sync/outgoing` 目录，不接受外部路径、替代目录或设备路径入库。最终文件固定为 `<operation_id>.adsn.zip`，临时文件复用 FilePublishPlan 的同目录确定性命名；路径只由 AppPaths 与已校验 UUID 重建。先在 operations 登记不可变发布计划及 localArchiveState=pending，再以私有权限排他创建临时文件、写入/fsync、哈希复核、不覆盖式原子发布及目录同步，最后才登记 ready。运行和恢复从固定文件有界读取，核对普通文件、链接/重解析点/硬链接、私有权限、大小和内容哈希；只从已经核验的内存正文发起本次传输。不存在或不匹配时不联网、不替换远端，保留记录/文件并返回稳定错误。缺少新状态的旧记录按 pending 处理，不能据此假定归档存在。

若文件已发布但 ready 提交失败，恢复核对现有完整文件后只补交 ready；若仅有完整匹配临时文件，可在同一原子计划下继续发布；临时文件不完整、目标冲突或路径类型异常时保留现场，不删除或覆盖。归档读取与发布通过 Platform 封装，数据库只保留状态与原计划的哈希/大小，不保存归档或绝对路径。存储写入使用固定目录预算锁串行，扫描最多 4096 个普通文件，包含临时和未登记残留，新增文件不得使总占用超过 2 GiB；超限、未知类型、读取失败均拒绝新增，不自动驱逐待恢复文件。终态归档默认保留，不能把远端孤立对象清理状态当成本地文件删除授权；I45 已补齐已登记 outgoing 终态归档的显式核验清理、收据恢复及独立 UI，临时/未知文件、incoming 暂存和远端残留清理仍待完成；完整 ADSN/1 及秘密检查由 I44 产品编排在发送前接入。该能力不开放原始字节写入 IPC，调用方仍必须完成非敏感完整快照验证。

实现：

- macOS/Linux 密钥链和路径适配。
- WebDAV 和 S3 一致性配置快照同步。
- WSL 配置支持。
- CLI 工具版本检测、安装和升级。
- Provider 余额和订阅额度查询接口。

WebDAV 与 S3 不直接同步活动数据库主文件、WAL 文件或设备运行状态；快照通过一致性读取生成，只包含允许跨设备同步的非敏感配置与资源。密钥链凭据不上传，设备专属路径及凭据引用在导入端重新关联，项目快照范围按第 20.2 节明确。云盘仅传递已关闭应用的便携目录，不支持多台设备同时打开同一数据库，也不引入自定义数据目录设置。

## 17. 测试方案

### 17.1 单元测试

- 数据库 CHECK、唯一约束和服务层校验覆盖 Provider `category`、路由尝试次数／超时范围及 `request_timeout >= idle_timeout >= first_byte_timeout`；非法值不能写入。
- Provider 字段补丁只修改目标字段。
- 每个已核实适配器版本的固定夹具覆盖 Direct、Routing、未知字段保留、用户自定义字段冲突、字段缺失、文件不存在、格式损坏和不支持格式拒绝。
- JSON、YAML 的未受管字段语义保留，TOML 的受支持注释和格式保留，dotenv 未改写行保留；未支持变体在写入前拒绝。
- 首次写入备份只生成一次。
- 临时文件写入失败时原文件不变。
- 已有目标替换与首次创建分别验证；失败时已登记临时文件可定位，权限从创建起正确。
- 外部修改后的哈希冲突和最多三次重算。
- 待完成记录登记前后、临时文件准备、哈希重算、部分发布及数据库提交各阶段的恢复与外部冲突处理；临时文件缺失或损坏不继续覆盖。
- 密钥链不可用时禁止明文回退。
- 含凭据恢复点的加密与解密失败、备份不可用时禁止覆盖原文件。
- 密钥链新凭据写入失败、写入结果未知、数据库提交失败、旧凭据清理失败、删除补偿和 OAuth Token 对轮换并发；密钥链不可用时状态保持可恢复且无明文回退。
- 四种协议已确认样例的请求、非流式响应与流式事件转换，交错工具调用关联、不完整事件和明确拒绝的语义。
- 熔断器 Closed、Open、HalfOpen 状态转换。
- 模型聚合别名和冲突处理。
- 整数费用计算和舍入。
- Provider 覆盖价、默认价回退、明确免费和缺价未计价的区别。
- 缓存 Token 口径归一化、累计快照转增量、未知用量与真实零值区分、整数溢出处理。
- `UnifiedMessage.content` 中文本、图片、工具调用的顺序保持不变；不存在独立图片列表，图片不支持时返回明确错误。
- MCP 导入和保存拒绝环境变量、Header、Token、密码等敏感正文，正确生成 `mcp_credentials` 引用；引用类型和槽位非法时拒绝。
- ADBK 信封随机 salt、AAD、KDF／AEAD 标识、密钥封装信息和认证失败；覆盖本机密钥链封装与恢复口令封装两种模式，篡改任一认证字段不得解密，密钥链不可用不得明文回退。
- 路由三种认证模式（`header_token`、`api_key_token`、`loopback_untrusted`）的资格判断、token 隔离和显式风险状态；浏览器 Origin 默认拒绝。
- FTS5 消息新增、修改、删除与 `session_messages` 同事务维护，重复消息 ID 不产生重复索引；重建索引、2 秒查询超时、最多 200 条结果和 1 MiB 单条消息长度限制生效；FTS5 未验证时不执行无界 `LIKE`。

### 17.2 集成测试

- SQLite 初始化、迁移和完整性检查。
- SQLite 目标平台 FTS5 能力探测和迁移回滚；启用／禁用 FTS5 的状态均不能破坏消息主表。
- 数据库备份和恢复。
- 多文件配置操作中途失败和重启恢复。
- 故障注入覆盖 pending 登记前后、备份创建与索引之间、临时文件写入／刷新、首个及后续目标发布、文件读回、数据库事务开始／提交／结果提交各边界；每个注入点模拟进程崩溃后重启并核对最终文件哈希、数据库 revision、恢复点和操作终态。
- Provider 切换后数据库指针和文件内容一致。
- 数据库与文件反向失败组合：目标发布成功而数据库提交失败时只在条件满足后前滚；数据库事务提交成功但 UI 丢失响应时仍能查询操作结果。
- 外部程序在读取后、发布前、发布之间和重启恢复期间修改目标；多文件混合 before／after、冲突内容和临时文件丢失均不静默覆盖。
- 连续并发及重复 `operation_id` 切换、Provider 编辑与切换竞态、MCP／Prompt／Provider 共用目标文件、锁等待后的新快照、跨进程单实例锁和无锁外部程序竞态边界。
- 配置权限不足、父目录不可写、备份创建失败、磁盘写满、刷新失败、备份文件成功但索引未写入、索引存在但备份缺失、密文损坏／密钥不可用均阻止目标发布或进入明确恢复状态。
- 路由服务启动、端口占用、停止和退出恢复。
- 端口配置变更先验证新监听再发布工具投影；端口占用不自动改端口，失败后原端口和工具配置保持可恢复状态。
- 路由 Header／API Key／回环非信任三种认证模式、错误路径归属、浏览器 Origin 拒绝和跨工具 token 隔离。
- 路由退出时恢复直连失败必须继续保留服务与可见状态；强制退出提示本机地址仍写在目标文件，下次启动能重试恢复。
- 首次只读发现不改动文件；文件不存在、字段缺失、格式损坏和重复导入分别符合适配器契约，不把畸形配置自动覆写为空默认值。
- 配置发布后重启要求和运行时状态按能力契约验证；UI 收到乱序事件、进程重启或漏收事件后重新查询，不能显示虚假的已生效状态。
- Provider 故障转移、不可重试失败、结果未知场景、取消与熔断恢复；日志队列背压和写入失败按决议策略呈现。
- MCP、Prompt、Skills 重复同步、禁用和移除时保留未受管内容；Skills 删除旧受管文件及复制中断后状态准确。
- 会话日志增量扫描、重写检测和去重。
- 同一 Provider 的工具专属配置互不覆盖，OAuth 双凭据可独立读取。
- 聚合默认项唯一、别名重启后稳定，单次请求的多次尝试只计一次逻辑请求。
- 路由与会话按不同到达顺序去重，归档后重扫和重复归档不增加费用。
- 日汇总正确合并未归档明细、缺价数量和完整请求耗时，不把未知成功状态算成失败。
- MCP 凭据引用与工具配置同步不落敏感正文；凭据更新、删除补偿和 MCP 删除级联保持一致。

### 17.3 端到端测试

- 新增 Provider。
- 编辑 Provider。
- 切换 Provider。
- 启动和停止路由。
- Provider 故障后自动切换。
- MCP 批量启停和同步。
- Prompt 未保存离开提示。
- Skill 安装和更新。
- 搜索和导出会话。
- 备份恢复。
- API Key 默认隐藏。
- 生产 Tauri CSP 为非空安全策略；会话、Prompt、MCP 描述和 Skill 文档中的脚本／危险链接按不可信文本渲染并通过受控 opener 打开外部链接。
- 云同步、导入导出、项目快照、CLI／WSL 和账号隔离等条目按第 22.12 节协议和第 22.15 节默认值执行端到端或真实环境验证；外部能力未核实则验收只检查预览、拒绝和状态一致性，不以模拟成功通过。

## 18. 性能目标

以下保留既定目标值；验收默认使用固定数据集、冷启动与热缓存各 10 次预热后采集 30 次，报告 P50/P95、硬件、系统、依赖版本和原始结果。目标达成仍需真实测量，不能用设计文字代替结果。

| 指标 | 目标 | 验收前须明确 |
| --- | --- | --- |
| 1000 个 Provider 列表查询 | 小于 50 ms | 数据大小、数据库冷／热状态，计时是否仅含查询及返回转换 |
| 普通配置切换额外耗时 | 小于 100 ms | 文件数量和大小、是否含备份／刷新／数据库提交；系统密钥链弹窗和磁盘异常单独记录 |
| 本地路由增加的回环处理开销 | 小于 10 ms，不含上游响应时间 | 请求规模、协议组合、并发量和计时边界，分别测量普通响应和流式事件 |

每次性能验证记录系统、硬件、存储、工具／依赖版本、固定数据集、并发、样本数、冷／热状态及原始结果。采用均值、分位数或其他统计量须先明确，不用单个最快样本证明达标；不擅自改变以上阈值。

工程约束：

- Provider 投影内容未变化时不重写工具文件。
- 使用共享 Reqwest Client 和连接池。
- 会话增量扫描不因单个文件变化重新解析全部历史，重写检测边界见第 13.1 节。
- 路由日志使用第 5.2 节定义的 1024 容量队列、100 条／250 ms 批量和 5 秒背压；不能以静默丢弃记录达成耗时目标。
- 启动阶段不全量扫描所有会话和 Skills，后台任务推送可关联进度。
- 长会话和达到确认规模的长列表使用虚拟滚动，普通列表保持简单实现。

## 19. 安全与故障处理

- API Key、OAuth Token 和 Authorization Header 不写普通日志。
- 日志采用结构化字段白名单；在异常、URL、Header、JSON/TOML/YAML 配置片段、上游错误响应和路径中做凭据脱敏，不靠单一正则清洗任意原始错误串。错误正文长度受限，日志包含 operation_id、工具 ID、脱敏错误码和发布阶段；默认不记录用户绝对目录。
- 默认不保存完整请求和响应正文。
- 配置导出不包含凭据正文，只保存非敏感内容与凭据引用。
- 密钥链不可用时禁止明文回退。
- 所有配置写入前检查文件可读写权限。
- 首次改写工具文件自动保存原始恢复点；含凭据文件必须加密备份，加密与恢复不可用时停止改写。
- 数据库迁移和恢复前自动创建安全备份。
- 本地路由默认只监听 `127.0.0.1`。
- 删除 Provider 前检查当前引用和项目引用。
- 路由停止前先恢复工具直连配置并读回验证；正常退出时恢复失败则按第 22.10 节阻止停止／关闭并保持路由可用，向用户提供重试及恢复入口。用户主动选择强制退出时明确提示工具配置可能仍指向本机路由，并保留 pending 与恢复材料。崩溃无法执行退出钩子，下次启动先恢复 pending。
- 应用退出时停止接受新的修改操作，等待配置操作到达提交或明确可恢复边界，排空路由日志队列；配置提交与日志排空结果分别报告。
- 若启动期间密钥链不可用，允许查看不涉及敏感恢复的只读信息；不执行凭据投影、含凭据备份解密或需读取凭据才能完成的 pending 自动恢复，提供保持文件并等待密钥链恢复的入口。
- 路由日志中的错误信息统一脱敏，限制单条错误长度。

## 20. 配置约定与待明确事项

### 20.1 配置约定

本方案的配置约定如下：

- 同时支持 Windows、macOS 和 Linux。
- 实现 Claude Code、Claude Desktop、Codex、Gemini CLI、Grok Build、OpenCode、OpenClaw、Hermes、Pi 和 MiniMax Code。
- Provider 预设覆盖官方 Provider 和四种通用协议。
- 默认路由地址为 `127.0.0.1:15721`；监听地址固定为回环地址，端口允许在 `1024`～`65535` 范围内配置，端口变更通过配置发布管线同步工具投影。
- WebDAV、S3、余额查询和 CLI 管理纳入完整开发范围。
- 不生成 `*_auth.json`、OAuth JSON 或其他明文认证文件。
- Agent Dock 自身只生成 `config.db` 这一份结构化配置文件；不生成独立的应用级 JSON、TOML、YAML 或 INI 配置。
- 不提供用户自定义数据目录。
- 不使用动态插件加载。
- Aggregation 支持 Claude Code 和 Codex。

### 20.2 待明确事项

I398 D09 局部实现与验收（2026-11-14）：真实Codex发现项目发布入口实际为skill.md，固定版本加载器精确要求SKILL.md。Platform现于目标锁与持久意图内核对普通文件、ASCII等价名、规范化身份及前后内容哈希，用MoveFileExW校正实际根入口名并刷新父目录；正文原子发布与名称校正为两步，中断沿原pending恢复。Application在同哈希发布、已发布正文续交及删除回滚中同样恢复名称；Windows禁用授权按既有ASCII折叠身份去重真实目录项与快照补偿路径，保留原文件摘要。普通资源不改名，源路径冲突与既有外改/链接/目录资格门禁保持，未改依赖、IPC、迁移或工具资格。Windows/Codex0.162.1/显式CODEX_HOME，官方摘要固定三件套，ProjectService生产授权入口、真实系统密钥链、回环Responses合成模型与stdio MCP。五阶段enabled/updated/rolled_back/disabled/reenabled实际观测Provider认证及模型、原用户与受管AGENTS.md、显式Skill正文、MCP声明/调用及从真实中文资源读取的结果带回后续模型请求。更新SQL完成故障后关库重开原ID续交/重放，删除故障后回滚重建中文目录与空文件/重放，干净禁用三类资源不注入，再启用恢复。config.toml注释/未知字段/关闭内置Skills设置及auth.json原字节保留，含认证首写点用真实密钥链解密逐字节核对。独立只读SQLite/WinCred存在性审计、应用树三种合成密钥扫描通过。相同最终测试程序另跑Claude2.1.220原生完整五阶段及生产预览后外改拒绝回归。相关默认并发320通过/0失败/6忽略，383.43秒；最终两个显式原生用例各1通过/0失败。新增名称/快照合并定向回归结果见日志，重叠不重复计数。生产cargo check --offline -j1 --lib通过，20份源码/脚本在两项检查前后摘要一致。最终Codex独立审计21引用不存在/20加密备份/53应用文件扫描；Claude为23/22/56。仅Windows固定Codex与Claude版本、显式随机目录和本地合成上游；真实Tauri项目联合、真实Provider账号/公网、Gemini项目联合、默认目录、macOS/Linux、跨设备/非协作外写竞态未验证。不是整库测试，忽略项不是通过，范围重叠不相加。名称校正故障中断以隔离状态模拟覆盖，未证明断电时设备持久性。清理密钥链后夹具ADBK不可再解密，解密证明来自清理前断言，密文/原生认证配置/原始模型请求不归档。I378历史并发失败根因与Messages跨协议流式初始用量仍待决。I394便携release未重建，不含I395至I398修改；全部77项整项状态保持，整体目标未完成。见[Codex项目联合发布与入口名恢复](验证/2026-11-14-Codex项目联合发布与入口名恢复.txt)。


I397 D09 局部实现与验收（2026-11-14）：真实Claude在正常执行后向独立.claude.json增加运行字段，项目第二次预览被历史整文件哈希永久阻断。Application组合现仅在Claude独立MCP目标、全部旧归属节点语义未变、旧快照synced且fileHash=desiredHash及已知project-native-v1/mcp-user-v1格式时，保留实际新文件中的非受管字段重新预览。受管节点变动/删除/禁用复活、未知受管节点、缺钥、坏快照及其他文件外改仍拒绝；预览后外改必须重新确认。未改依赖、IPC、迁移、前端或工具资格。Windows/Claude Code2.1.220/显式CLAUDE_CONFIG_DIR，固定摘要真实CLI、生产ProjectService预览/发布/续交、系统密钥链和回环合成模型/MCP，未使用in_isolation。五阶段enabled/updated/rolled_back/disabled/reenabled实际观察Provider认证及模型、用户与受管Prompt、Skill发现/加载、Read中文资源、MCP声明/实际调用及结果带回模型。SQL完成故障后SQLite关闭重开原ID续交/重放，删除故障后回滚重建中文资源与空文件并重放；禁用不再注入三类资源，再启用恢复。最终用例另验生产预览后外改返回external_modified、目标与资源保持、无pending，然后重新预览成功。首写含认证原文恢复点以ADBK/真实系统密钥链解密逐字节相等，应用目录扫描未发现两种合成密钥；退出后独立WinCred存在性检查全部随机引用不存在，SQLite只读完整性ok且哈希不变。三项新增隔离回归最终通过；相关默认并发313通过/0失败/5忽略，398.03秒，非全库，范围重叠不相加。显式原生测试另1通过/0失败（最终轮），忽略项不当作通过。生产cargo check --offline -j1 --lib通过；15份源码/脚本在检查前后摘要一致。仅Windows固定Claude版本及显式目录，合成上游不代表真实账号或公网；未验真实Tauri项目操作、Codex/Gemini项目联合、其他平台/默认目录、跨设备恢复、非协作进程竞态。清除测试密钥链后夹具内ADBK不可再解密，密文未归档，解密证明来自清理前实际断言。I378历史并发失败根因、Messages跨协议流式初始用量待决保持。未重建release，I394便携包不含I395/I396/I397修改；全部77项整项状态保持，整体目标未完成。见[项目联合原生发布与恢复](验证/2026-11-14-项目联合原生发布与恢复.txt)。


I396 D09 局部实现与验收（2026-11-13）：§12.4扩展无Unicode大小写映射的最终文件名，替代I395仅ASCII文件名的限制。Windows隔离真实文件/SQLite/ADBK与内存凭据验证首次发布、更新、加密首写点原字节与Unicode身份、SQL故障重开原ID续交/暂存篡改拒绝/重复续交、外改拒绝、删除回滚重建中文目录/中文空文件/Emoji文件、禁用再启用及首写点复用。中文和Emoji目标创建前后/原子替换后的锁身份及ASCII扩展名变体的锁/暂存身份一致；不同Unicode名称不混淆；两个实际8.3路径别名与原路径互斥通过，其中中文目标只有父目录转为短名，Emoji目标还发生最终文件名转换，不扩大为所有中文文件短名已验。真实子进程另覆盖中文文件名在创建前后跨副本互斥、退出跳过Drop后释放。相关默认并发回归310通过/0失败/4忽略，770.67秒，非全库。4项显式CLI/系统密钥链测试不计通过。生产cargo check --offline -j1 --lib通过（28条既有告警），13份源码在两项检查前后摘要一致。本轮未验真实Tauri/CLI/账号/系统密钥链及macOS/Linux、非协作进程外改竞态；其余工具/目录形状转换/Unicode大小写路径仍未完成或受待决门禁约束。I378历史并发失败根因和Messages跨协议流式初始用量待决保持。未重建release，I394便携包不含I395/I396修改；全部77项整项状态保持，整体目标未完成。见[项目Skills中文文件名发布与恢复](验证/2026-11-13-项目Skills中文文件名发布与恢复.txt)。


I395 D09 局部实现与验收（2026-11-13）：§12.4限定支持无Unicode大小写映射的父目录及ASCII文件名，项目发现/组合/Repository声明/ADBK和缺失父目录规范化现共用明确边界。Windows隔离后端308通过/0失败/4忽略，生产Rust检查通过；不能视为真实CLI/密钥链、非ASCII文件名、大小写敏感目录或三平台资格。I378历史间歇失败根因不关闭，整项状态保持。详见[项目Skills中文目录发布与恢复](验证/2026-11-13-项目Skills中文目录发布与恢复.txt)。


I392 原生日志与刷新容量边界（2026-11-12）：S1/S3/S5/S8/U1只补充Windows Claude2.1.220/Codex0.162.1/Gemini0.64.0、真实日志+回环响应、正式IPC索引/搜索/命令预览/去重的联合证据；0.166.0未获支持资格。TaskScheduler普通8/control4不变，工作区主刷新一次至多4、绑定/额度各顺序并在批间/逐项检查代次；不改变任务资格、不自动重发写入。修复后没有重现队列满，不承诺所有任意并发场景不出现LockBusy。原失败大纲重试按钮未单独执行，已有恢复能力不由此提升验证状态；真实账号、全部消息组合与跨平台仍未验证，I378/I389历史根因不关闭，全部77项保持。见[原生日志桌面与刷新容量](验证/2026-11-12-原生日志桌面与刷新容量.txt)。

I391 S3/S4/S5桌面与搜索边界（2026-11-12）：既有“文本或元数据”检索修复限定会话详情，元数据仍为序列化JSON字面匹配及SQLite ASCII lower语义，不升级为字段解析搜索；正文保留trigram FTS，重复命中只返一次，现有脱敏和错误合同保持。真实Windows嵌入资产debug程序的675条合成索引、真实IPC/CSP/解码及重启/离线核验补充桌面子范围，不开放任何原生写入或外部协议资格。导航/关闭失败保留并通过等待正式idle完成复验，源码key重挂refresh和实际IPC支持本轮等待缺口解释，不关闭I389历史待查；I378间歇失败与I390原全量失败保持。结果及证据见§13.2 I391与[会话消息真实桌面与元数据搜索](验证/2026-11-12-会话消息真实桌面与元数据搜索.txt)。

I390 S3/D04回归边界（2026-11-12）：图片修复不扩大来源或协议资格；Windows真实组件/Chrome解码与IPC替身分开记证，首版来源重置竞态及脚本失败保留。完整Rust唯一失败为旧Anthropic流夹具缺失原生身份、content和合法块开始/索引/结束，诊断响应明确parse_failed；补齐夹具及I386总prompt所需的明确缓存零，保持原断言与生产观察器拒绝规则。定向198通过/1忽略不替代原全量失败，不据本轮关闭I378历史间歇失败、I389导航忙碌根因或Messages跨协议起始用量待决。完整证据见§13.2 I390与[会话图片解码反馈](验证/2026-11-12-会话图片解码反馈.txt)。

I389 D14/S7桌面验证记录（2026-11-12）：本次仅验证既有I108/I241完整轮次复制与D14 indexed_sessions删除保留语义，无新删除范围/凭据/协议资格。合成索引、剪贴板故障注入与真实后端/剪贴板读回分开记证；组合脚本导航被忙碌守卫拦截后恢复可操作，未定位原因，不绕过守卫或清库，独立续查原现场取得删除与重启证据。完整结果见§13.2 I389与同名交付证据。

I388 首轮回归发现及修正（2026-11-11）：148通过/4失败/1忽略，原失败日志保留。通用Gemini JSON适配器还被Messages专用I365调用；新总输出投影错误影响其既有候选计量，故原适配器JSON基础字段保持，新客户端计量只由Runtime的Chat/Responses→Gemini路径覆盖，Messages专用路径不改变。测试harness的missing_usage清理不得重新序列化原生Gemini已有原字节，也不得改变Messages专用样例。Responses SSE含delta/done/最终output多个合法快照，不得把全文出现次数当作重复delta；新测试只计output_text.delta并检查唯一正文。blocked样例不得用可变索引自动插入candidates:null，应通过get_mut处理既有候选，继续保持无候选安全拒绝合同。原生观察器格式、终态、用量未知和不重试边界不放宽，修正后复跑同范围。

I388 D04局部决议（2026-11-11，编码前登记）：Chat/Responses到Gemini上游的通用转换丢失缓存/额外计量，按§11.3 I388复用原生观察器；客户端总输出与内部原生候选计数明确区分，工具提示未知映射不伪造费用或总数。SSE新增仅供既有转换的完整帧读取方式，原生入口终帧继续留待EOF；未知签名/跨设备/真实工具资格不扩大，其他模块继续推进。

I387 首轮回归兼容性核对（2026-11-11，修正前登记）：首轮130通过/1失败/1忽略，旧I182实际HTTP测试的response.created缺object，导致原生观察器在首帧拒绝；须补合法身份。进一步比对§20.2 I182，既有Chat转换已明确支持incomplete/content_filter，初版I387仅允许max_output_tokens会缩小已支持范围，故修订合同：Chat专用JSON/SSE转换接受无error且身份/计量有效的max_output_tokens或content_filter，分别保留length/content_filter；其他未知原因或failed拒绝。现有Gemini专用feed_for_conversion长度边界不变，原生Responses入口仍拒绝incomplete。旧failed断言由笼统unsupported_format改为原生明确upstream_rejected，保持脱敏/不重试/归属验证。原失败轮留证，不计通过。

I387 D04局部决议（2026-11-11，编码前登记）：Chat入站到Responses上游的既有转换计量不再从Chat反算；采用§11.3 I387原生观察器及缓存/推理投影合同，限定替代旧转换丢失细分/定价资格的行为。原生Responses入口不改变，其他入站已独立实现的路径不重写，真实工具/账号和跨平台门禁不变。

I386 D04计量局部决议（2026-11-10）：I362关于“不改变既有Chat/Responses/Gemini费用口径”的历史边界，在Chat/Responses入站到Messages上游的已授权JSON/SSE子范围由§11.3 I386合同替代。该路径复用原生观察器和同一固定SDK的明确普通输入/缓存读写字段，客户端投影与内部账目分离；不扩大Gemini路径、真实Provider/模型资格、TTL计价或签名无损资格。Messages上游完全缺失用量时沿原合同不发送空usage占位帧；基准夹具显式零缓存时必须保留0，不能继续断言未知。验收与中间失败见[Messages上游独立计量](验证/2026-11-10-Messages上游独立计量.txt)，实施结果以实际最终回归为准。

I385 桌面验收发现与局部决议（2026-11-10，S2，编码前登记）：当前Windows真实调试程序在合成3会话/24272消息（约94MiB正文）数据上，消息FTS筛选超过30秒页面等待窗口，后续真实IPC最终返回正确唯一会话，不能计为及时可用。Repository当前使用逐会话相关EXISTS，可能重复FTS查找；同测试库的Node SQLite EXPLAIN确认相关子查询形态，改为非相关IN集合则只构建一次命中会话集合（Node引擎计划/3ms样例不等于Rust bundled或真实IPC时延证明）。决议：FTS分支改为id IN命中session_id集合，保留参数化语句、短词fallback、其他筛选、排序和稳定分页，重复命中不重复会话。补多会话多命中/无命中/组合筛选与分页测试，重建真实程序后用同数据重验，不仅凭计划宣称根因关闭。未确认初始化等待/早期脚本选择器时序均保留，不能与FTS慢查询混作已定位问题；原生来源、外部账号及跨平台门禁保持。

I383 实施与验证（2026-11-10）：Application TaskScheduler落实普通8/控制4的独立有界许可，许可随真实阻塞闭包释放；8个既有状态/取消入口迁移，保持主窗口、操作归属及不可取消阶段校验。新增5项确定性测试覆盖双通道满载独立性、真实SQLite取消、调用方中断不提前归还许可、错误/展开panic释放及非法操作拒绝。最终调度器与CLI变更联合定向12通过/0失败/2忽略，生产Rust检查和格式/差异检查通过。修正前完整默认并发1680通过/1失败/39忽略，唯一失败为下述旧CLI断言，修正后定向通过但未重跑完整套件；原失败不抹除。真实WebView/IPC饱和、系统密钥链、原生CLI/账号及跨平台联合未验；其他专用状态接口仍一般通道，数据库/文件锁时延不承诺抢占，release panic=abort不承诺可恢复。I378间歇失败待定位及77项整项状态保持，详见[长任务独立控制通道](验证/2026-11-10-长任务独立控制通道.txt)。

I383 完整回归发现及局部决议（2026-11-10，断言修正前登记）：CLI缺失旧候选测试在完整并发和独立执行均收到PathConflict，原断言PermissionDenied失效。已追到恢复分支的CliArtifactWorkspace::open_existing：普通文件不存在直接path_error→PathConflict，未使用TaskScheduler；不存在重试网络/自动建槽。生产行为保持，仅将该负例改为精确PathConflict，继续执行原选用不变、父recovery_required及cli目录不创建断言；已有坏exe分支仍须RuntimeUnconfirmed。原完整失败及独立复现必须保留，新断言编译后定向复核，不将旧完整轮标通过。其他失败和I378待定位不据此关闭。

I383 长任务控制通道决议（2026-11-10，责任：Agent Dock开发，合同见§22.13）：工作队列8个许可和状态/取消共用，满载时控制会返回LockBusy；项目准备取消原无独立容量上限。以独立4个短控制许可替代上述控制入口的一般工作许可及项目准备取消的无界阻塞派发。主窗口权限、operationId/owner/动作核对、批次子任务归属及发布事务不可取消阶段继续由原服务裁决，通道不授权文件发布、重试网络或读取秘密。CLI批次无活动worker时既有取消收尾仍可取得目标锁并更新原子任务收据，不引入CLI执行/下载或业务配置发布。控制通道满载需显式重试；数据库锁/文件锁和SQLite语句执行期间的时延不承诺抢占，专用大详情/待恢复列表仍保留一般工作通道。真实Tauri窗口与跨平台饱和联合另验，实施结果另记。

I382 完整会话读取取消与一致性决议（2026-11-10，责任：Agent Dock开发，S6/S7，编码前合同见§13.2）：原完整读取持有主数据库互斥锁直至全部消息解码，期间通用取消不能登记；会话头/计数/正文也缺少显式同一读快照保证。按§13.2改为既有固定主库的独立只读事务、逐32条消息的原操作取消核对，完整导出/复制共用一致性读取，持久任务才绑定取消检查。只修复内部读取和响应边界，不扩大D03/D14的来源或删除资格。SQLite单语句、系统密钥链和工作队列耗尽时的取消入口时延仍不由本增量保证；真实桌面、外部CLI/账号、系统密钥链和跨平台需单独验证，结果另记。

I381 验证结果（2026-11-10）：4项新增后端及相关默认并发518通过/0失败/6忽略，真实暂存边界并发取消零发布/回滚和原子发布后的取消拒绝有实际文件证据；正式组件首次11项/续交8项IPC替身交互及Rust/前端/格式/差异检查通过，全部任务已终态。只替代I380首次登记前的产品入口缺口，不扩大外部资格；真实窗口IPC/队列耗尽及CLI/密钥链/跨平台联合仍未验证，I378三项未定位保持。见[首次项目准备取消](验证/2026-11-10-首次项目准备取消.txt)。

I381 D09 首次准备取消决议（2026-11-10，责任：Agent Dock开发，编码前登记）：按§12.4 I381建立独立瞬态准备ID及有界运行租约，接通原预检/首次发布到I380检查；取消用精确ID及真实SQLite登记状态判定，不能凭前端声称尚未登记就绕过不可取消边界。新增主窗口取消命令，但不新增文件/凭据投影资格或主存储；预检不产生虚假的持久操作/成功收据。注册租约覆盖排队和真实工作寿命，失败正常释放；界面与原调用结果闭环。旧I380首次登记前的入口缺口仅在实际验证后局部替代，I378间歇失败和其他外部/业务待决保持。

I380 取消传播验证结果（2026-11-10）：补充的核验权限及准备失败处理已通过6项定向与514项扩大默认并发回归，0失败、6项外部测试忽略；正式组件IPC替身8项交互、Rust/前端/格式/差异检查通过。原间歇失败本轮未复现，仍未定位；首次登记意图前界面取消和真实外部环境仍未完成或未验证。所有任务已终态，原始失败、实现位置与结果见[项目准备与 Skills 扫描取消](验证/2026-11-10-项目准备与Skills扫描取消.txt)，不扩大CLI/凭据投影/跨平台资格。

I380 D09 准备取消传播决议（2026-11-10，责任：Agent Dock开发，编码前登记）：项目组合内部新建令牌且两个Skills扫描传入空检查，导致调用方取消丢失；续交核验没有逐步读取持久取消。沿§12.4 I380补齐只读准备的检查传播和轻量持久取消读取，不能把取消当作成功、丢失原恢复方向或改动原子提交边界。不新增外部写入/凭据投影范围、IPC或数据库迁移；未登记意图前的界面取消仍列未完成。I378三项并发失败原因继续待定位，与本增量无已证实因果关系。

I380 首轮验证发现及补充决议（2026-11-10，状态转换编码前登记）：首轮3通过/1失败表明，通用中断分类及失败登记均将待恢复操作cancellable置0，原产品续交全程不能通过通用API登记取消。续交取得CLI授权、凭据/备份串行锁并核对原持久意图后，专用事务仅将本项目原操作cancellable设1，保留recovery_required阶段、原文件集及恢复方向；该事务不授权发布。读目标/密文、源/目标扫描及重组期间都可通过既有通用取消API持久登记；成功进入发布的原事务再次核对取消并关闭权限，不能在事务内执行会重新取数据库锁的检查。所有开放后的准备失败沿既有待恢复登记关闭权限，取消位保留，持久取消只能明确回滚；只取消运行令牌仍允许重新确认续交。若进程中断且操作仍处于待恢复核验，启动只关闭残留取消权限，不发布文件、不清除意图或取消位；不把历史待恢复操作全部开放取消。既有前端按cancellable显示入口，本次无新增IPC/前端契约；需覆盖失败关闭、启动关闭、持久取消/发布事务竞态及原ID回滚。源捕获补齐读后/返回检查以满足§12.4粒度，结果另记。

I379 定位结果（2026-11-10）：补齐测试诊断后，默认并发不含大目录285通过、含大目录286通过，两轮0失败/4忽略；I378三项本次未复现，未取得根因，待定位保持。只有故障注入命中/条目实际计数等观测得到增强，没有生产修复结论；输入和结果见[并发失败诊断](验证/2026-11-10-项目Skills并发失败诊断.txt)，不改写I378原失败记录或扩大外部资格。

I379 D09 并发失败定位约定（2026-11-10，责任：Agent Dock开发，P13/P14/M12/T14，编码前登记）：沿I378未定位三项失败，先补测试证据：故障注入须确认真正命中；恢复点记录公开错误代码及已达文件发布边界；目录负例记录扫描返回文件数与扫描前后实际条目数量。只记录固定测试样例的阶段/计数/稳定代码，不输出恢复原文、密钥、认证Header或用户目录。保持原预算、原默认并发与原断言，不以4线程、忽略失败、自动重试或缩小边界宣称解决。原因由实际复现决定，若需生产修复另补本节合同与§12.4；本约定不开放外部能力，结果另记。

I378 执行发现的并发验证待定位事项（2026-11-10，责任：Agent Dock开发）：默认并发第二轮的发布准备中断、恢复点计划恢复、20001业务条目负例出现三项失败；同一最终程序独立复现三项均通过，4线程复核亦通过，不能证明默认并发下问题已解决。原始场景/结果见[暂存扫描预算证据](验证/2026-11-10-项目Skills暂存扫描预算.txt)。保留失败记录，不降低业务预算/断言、不放宽生产写入核验、不伪造整轮通过；下一步需固定并发输入和文件观察证据定位原因，其他授权范围开发继续推进。

I378 D09 暂存扫描预算决议（2026-11-10，责任：Agent Dock开发，P13/P14/M12/T14，编码前登记）：I374先用普通capture扫描完整目录，再剔除原操作暂存，会把合法10000文件/64MiB的业务目录因自有暂存判成超限；长父目录还可能令私有暂存相对路径超过业务512字节。复用同一扫描核心，在真实读取、普通类型及摘要/大小核验后才排除后端从原操作与冻结目标推导的精确暂存，普通扫描不变；最多10000暂存/64MiB独立资格，未知/外来/目录/链接/损坏不能享受豁免，不能扩大业务或目标授权预算。输入/输出/失败及验收边界见§12.4 I378。沿I124～I126已有显式Windows根，不增加外部兼容范围；实际生命周期验证后才局部替代I374～I377含自有暂存的预算恢复限制，其余门禁保持，实施结果另记。

I377 D09 Skill长逻辑身份决议（2026-11-09，责任：Agent Dock开发，P13/P14/M12/T14，编码前登记）：项目与原生Skills清单接受最长512字节/32段/单段240字符的安全相对路径，而恢复点逻辑ID总长160字节，使合法首次新建文件后续无法备份修改/删除。本轮只将精确tool.skill.<规范非空UUID>.<ASCII安全相对路径>命名空间按既有相对路径预算校验，完整ID长度由固定前缀/UUID/相对路径自然界定，不新增任意更大上限；普通工具配置ID保留160字节及原字符白名单。声称Skill命名空间的短ID同样必须满足完整语法，不能经普通ID分支绕过UUID/路径校验。既有规范Skill逻辑ID保持原文、不哈希改名、不迁移已有索引或密钥引用；ADBK/1、原路径绑定、固定密文UUID文件名和秘密检查不变。512字节/32段/单段240边界及超限、设备/跳转/非ASCII/错误工具/非法UUID反例须验收，真实Windows长路径下验证首次发布→更新/备份→禁用/再启用、原ID续交及删除回滚，不能以仅Domain校验通过宣称全链。沿I124～I126既有工具显式目录与I37长路径原语，不开放默认目录、非ASCII/大小写敏感目录、跨平台或未知工具资格；结果另记，局部替代I375/I376超160逻辑ID未完成范围。

I376 D09 项目 Skill 删除回滚决议（2026-11-09，责任：Agent Dock 开发，P13/P14/M12/T14，编码前登记）：I374/I375接通正向删除与续交，但通用回滚计划尚未保留after_exists，已删除文件被误判外改；本轮从同事务核验的项目冻结意图读取逐文件存在状态与逻辑身份，不依据空哈希推测缺失，不依赖当前资源正文/Provider凭据重新生成原文。旧无原生意图的多工具pending保持既有普通文件语义，不自动授予删除或建目录能力。回滚只接受实际before或精确after存在状态；原先非空文件删除后重新出现真实空文件，即使匹配after空哈希也冲突；原先即为空文件时实际空文件属于合法before状态。恢复前核验实际ADBK密文/密钥/原路径/原摘要及工具/逻辑身份，仅有效项目Skill恢复可按I375创建缺失父目录并重新核验锁。全部剩余原文准备完成前不得移除本次新增文件；逐个恢复前复核锁和哈希。失败保留pending、密文和合法暂存，原ID重开可续回滚，方向持久化后不得改为正向续交；SQL完成失败不能虚报成功。没有变化的原文件可保持原状态，重放不再读取旧来源。项目意图读取须按既有10004文件预算完整核对，不能沿遗留9行上限截断。沿现有Windows显式Skills资格，不开放其他平台/非ASCII路径/目录形状转换；目录可失败后留空，不递归删除。验收样例覆盖嵌套/空文件删除、缺失父目录恢复、准备/部分恢复/SQL失败重开、外部空文件/链接/密文或密钥异常、混合新增与删除且后续目标冲突整组停止；实施结果另记。

I375 实施中新增冲突与决议：首次嵌套脚本可以创建，但禁用时恢复点计划旧逻辑ID仅接受字母、数字和 `._-`，因此拒绝既有项目计划中的 `tool.skill.<UUID>.scripts/run.sh`。恢复点必须接受项目已定义的Skill逻辑身份，不能绕过备份删除文件。本轮仅增加精确工具前缀、规范非空UUID及ASCII安全相对路径的Skill分支，复用 portable_snapshot 相对路径校验；保留逻辑ID总长160字节、加密信封、密钥引用和源路径绑定限制。普通配置逻辑ID不开放斜线；相对跳转、反斜线、绝对路径、设备名、空分量、其他工具前缀和非ASCII仍拒绝。验收必须覆盖首次发布后的嵌套删除及恢复点输入反例，首轮失败如实保留。

I375 D09 缺失父目录的计划与路径身份决议（2026-11-09，责任：Agent Dock 开发，P13/P14/M12/T14，编码前登记）：I374 实际证明现有项目链要求父目录已存在，I313 的后置创建原语不足以完成首次发布/目录整体被清理后的续交。本轮区分只读计划与实际写入：Platform 路径检查允许目标及部分父目录尚不存在，仍逐级核实全部已有祖先，拒绝链接、Windows重解析点、非目录祖先、设备/备用流/相对分量；规范化以最近的真实现有祖先加缺失分量确定身份。Windows 缺失父目录分量限ASCII，已有Unicode祖先保持原支持；固定本地卷、ASCII文件名和跨副本目标锁规则不变。预览、生成暂存路径、数据库意图和锁定均不创建工具目录；FilePublishPlan.prepare 不创建目录，父目录未准备则失败且目标不变。只有原有已授权、已确认的固定显式 Skills 发布在登记原意图后复用 native_skills::directory 创建目录，随后重新核对路径/锁/原哈希，原子发布和加密恢复规则不变。允许空目录在失败后保留，不自动递归清理，不宣称目录项与SQLite原子提交。路径身份在目录创建前后必须相同，新出现链接/文件/别名冲突立即停止；不协作外写竞态继续按§9/§22.8描述。该通用能力不授予未知工具/平台/默认目录/任意配置初始化资格，外部Skills格式和显式根依据沿I124～I126。验收样例为固定显式根下缺失Skills目录/嵌套脚本、预览零副作用、首次创建、缺失目录禁用不重建、中断后目录整体清理的原ID续交，以及普通文件/链接替换、Windows别名和跨副本锁拒绝；结果另记。

I374 D09 项目 Skills 禁用收据决议（2026-11-09，责任：Agent Dock 开发，P13/P14/M12/T14，编码前登记）：当前代码已有受管文件删除计划，而I311～I313仍将删除/禁用列为未完成，按实现与验收分开处理。本轮补齐固定显式目录、已提交归属和普通文件范围内的禁用/删减闭环：仅删除原归属清单且原哈希一致的文件，保持未知文件冲突停止、目录形状转换及非ASCII路径门禁；Skill归属独立于具体输出文件参与重组核验和最终数据库联合提交，空目录及重复禁用也保存空清单，不把收据挂在另一Skill上。禁用沿用最后已核实源摘要，不重新读取源文件；从未取得归属且无目标文件时不虚构历史归属。中断续交重组相同文件存在状态和独立归属，数据库失败保留原意图及恢复点；删除前预览和原子边界沿现有项目确认。已有单文件删除/备份原语及固定版本Skills外部依据沿I124～I126，不扩大工具/平台、默认路径、目录权限或凭据投影资格。外部删除、旧快照缺失的处理必须由本轮测试单独核实，未覆盖范围继续拒绝，不将代码存在视为已交付。

I374 D09 实施补充决议：允许再启用复用同路径唯一可核验的历史首写点，初始发布和续交均实际解密验证，不能因本次目标不存在而替换或忽略旧点；当前不存在只表示本次回滚应删除新文件。无历史归属的首次写入完成时，仅以冻结不存在输入和目标完整清单一致接受本次生成文件，不接受外部同文文件。目录被删空和整个父目录缺失分别验收：前者允许有原归属与快照证据的禁用终态，后者仍受规范化门禁约束，I344 的局部原语测试不代表生产授权路径已打通。§12.4 与本轮证据优先描述该精确实现范围，旧轮记录保留历史事实，不据其扩大兼容性。

I374 Windows 身份补充：当前已核实路径规则将目标规范化为小写，因此源 SKILL.md 与本次发布产生的 skill.md 在目标合并、输入键、重扫和新逻辑 path_id 中使用同一 ASCII 大小写身份，保留实际目标摘要；源清单内部的大小写碰撞仍拒绝，非 Windows 的跨源/目标大小写冲突门禁不变。此限定子范围替代 I309 的跨源/目标一概拒绝描述。历史首写点若仅在 path_id 大小写上匹配而精确身份不同，或出现多个别名，必须 backup_unavailable，不得另建首写点；本轮不自动迁移旧索引。该决议只使用现有 Windows 规范化规则，不授予非 ASCII 文件名、大小写敏感目录或其他平台资格。

I374 暂存与存在性补充：续交不对已由实际缺失确认并登记 published 的删除再登记一次；创建空文件时须同时核对 actual_exists 与目标存在性，不以相同空哈希跳过发布。原归属/快照共同确认的缺失到缺失终态只适用于有效 Skill、空内容摘要及无正文，不允许任意配置删除。重扫仅排除当前 operation_id、准确暂存路径及目标摘要/大小匹配的普通暂存文件；恢复入口仍先沿 FilePublishPlan 验证暂存，其他操作或损坏暂存拒绝。暂存仍计入原生扫描既有文件数/总字节预算，超限保留现场并拒绝，不以自动清理或放宽预算掩盖未覆盖的大目录恢复范围。

I373 D04 局部决议（2026-11-09，责任：Agent Dock 开发）：按§11.3合同支持 Chat SSE 顶层可选字符串 obfuscation；OpenAI Docs 官方 streaming-events/create 索引明确默认填充及 include_obfuscation 语义，直接页面403如实留证。仅校验并保留原生字段、在跨协议输出丢弃无业务语义的填充，不关闭上游默认填充、不为目标协议伪造等价安全能力；已声明的跨协议转换不承诺维持上游流块长度保护。Messages 跨协议流式的起始必填用量与 Chat 尾部用量冲突继续待决，发送前门禁保持；不开放正式工具、凭据投影或额外外部网络资格，验收结果另记。

I371 D04 局部决议（2026-10-30，责任：Agent Dock 开发，P4/R2/R7/R8）：按§11.3 I371及已留存的 I368/I369 字段依据、当日 OpenAI Docs 官方索引的 Responses create/streaming-events 摘录，接通 Gemini→Responses SSE 的无状态文本/函数子范围。直接官方页面403，不声称已读取页面或真实账号验收。发送前校验输入；原生观察器与增量/完成/最终快照一致性共同验证，真实EOF前不发布成功终态或完整函数对象；未知字段/签名/思考/引用等继续拒绝。仅替代旧 Gemini→Responses SSE 未完成描述，不开放 Messages 跨协议流式、正式工具接管、多方法契约、凭据投影或额外网络资格；真实账号/SDK/CLI、系统密钥链及跨平台独立验收，结果另记。

I370 D04 局部决议（2026-10-30，责任：Agent Dock 开发，P4/R2/R7/R8）：沿 I368 已留存的 streamGenerateContent/discovery/固定 SDK SSE 解析依据及 I369 函数/用量字段依据，按§11.3合同实现 Gemini→Chat Completions SSE。仅既有精确 stream 后缀及 alt=sse 范围，生产工具资格、凭据投影和网络许可不变；实时文本，函数对象与成功终态经真实 EOF 校验后发布，坏尾/坏参数/推理或未映射语义失败关闭，已响应后不重试。转换器保留原始重复 usage 细分并独立计量，未知不补零。此局部决议仅替代旧记录的 Gemini→Chat SSE 未完成描述；Responses/Messages 上游的 Gemini 跨协议流式继续发送前 unsupported_format，正式 CLI/多方法契约、外部账号/SDK/系统密钥链及跨平台仍待独立验收。以下本机测试结果另记，不据合成上游授予正式工具资格。

I369 D04 局部决议（2026-10-30，责任：Agent Dock 开发，P4/R2/R7/R8）：已读取 Google v1beta discovery 与 OpenAI function-calling 官方页面，明确函数 ID/结果关联、Google Schema 和 strict=false 的保留边界；字段依据及源哈希见[官方摘录](验证/2026-10-30-Gemini跨协议JSON字段依据.json)。按§11.3合同开放 Gemini generateContent 到三种上游的限定 JSON 转换，新增 bridge 复用既有 Runtime、适配器与原生观察器，不扩大工具资格、凭据投影或网络许可。请求空文本/空 system 拒绝，system 与 contents 合计纳入1024块预算；工具最多128项。无法无损转换的输入在上游前拒绝，已响应后转换失败不重试。此局部决议仅替代 I367/I368 的入站跨协议 JSON 未完成描述；跨协议 SSE、正式 CLI 接管和配对多方法契约继续待实现/核实，真实账号/SDK/CLI/系统密钥链/跨平台仍须独立验收，不解除阶段0或77项整项门禁。

I305 门禁补充（2026-10-27）：Skills 原生同步的同级普通文件误判已修复并由隔离测试覆盖；此修复只收窄路径检查误报，不改变项目 Skills 原生目录尚未核实的发布边界。项目原生组合仍不得把数据库 Skill metadata 当文件字节，也不得把单 Skill 同步合同冒充项目联合发布。

I306 门禁补充（2026-10-27）：Skills 原生文件的执行位纳入冻结清单和发布后读回语义；Unix 权限专项在非 Unix 环境保持条件忽略，不能以 Windows 结果推断 macOS/Linux。权限修复不扩大项目 Skills 联合发布、默认路径或真实 CLI 兼容范围。

I307 门禁补充（2026-10-27）：原生 Skills 源采集必须在同一核实文件句柄内读取正文并复核大小、修改时间和执行位；采集期间变化稳定返回 `external_modified`，不得用第二次路径读取覆盖第一次观察。该收紧不开放项目 Skills 目录联合发布或新的工具/平台范围。

I304 首次项目原生发布门禁决议（2026-10-27，责任：Agent Dock 开发）：按§12.4新合同开放已核实的Windows直连完整文件集；现有主配置、MCP、伴随认证与Prompt契约及显式资源目录门禁全部保留。只复用已核实组合和ADBK恢复机制，不开放Skills目录、路由/聚合、历史未记录模型、默认资源路径或跨设备密钥恢复。原ID待完成与首次执行分离；原生状态/续交/回滚经主窗口生产入口开放时必须保留原意图及方向约束。新能力是否已接通前端、验证环境及未实现部分由交付记录逐项说明，不以合同代替实现结果。实施状态：后端编排、四个主窗口命令、类型化前端确认/待恢复入口已接通并通过 Windows 隔离测试与浏览器隔离替身验证；真实 Tauri/CLI/系统密钥链/跨平台、Skills 目录和真实外部联合仍未验证或未实现，故不解除阶段0或相关需求整项门禁。

I303 中断续交门禁决议（2026-10-27，责任：Agent Dock 开发，P6/P7/P13/P14/M3/M4/M8/M15/T14）：采用§12.4新合同。旧 pending 缺少持久恢复方向，不能从当前 before/after 分布判断是否曾开始回滚，因此保持只回滚；只对新登记版本开放明确确认后的后端续交。任一恢复点尚未封存/索引则不续交，不从已被替换目标重建原文，保留现有恢复点恢复/回滚入口。发布意图不允许重算；所有工具当前生产路径及CLI必须重新授权，路径覆盖变量变化不得把旧绝对路径当当前授权。取消发生在发布前时保留pending；原子发布及联合提交阶段不可取消。实现不得借恢复放开Skills目录、路由/聚合、旧未记录模型、未核实平台及默认资源路径。新增后端入口不代表已开放IPC、恢复界面或真实外部联合验收，实施结果单独记载。

I302 联合提交与恢复边界（2026-10-27，责任：Agent Dock 开发，P6/P7/P13/P14/M3/M4/M8/M15/T14，已决议）：采用§12.4内部完成合同；项目配置结果的tool_id、revision均为NULL，不能把项目revision解释为工具绑定版本。完成cursor总预算16MiB，写入和原ID重放采用相同限额；每文件恢复点计划上限64KiB且仅允许首写/操作回滚两类各一份，必须已经封存并索引。项目意图只持久化来源摘要，未包含可完整枚举的旧归属/快照外MCP身份，因此任一project_native_apply pending存在时暂时全局阻止MCP删除及凭据变更准备，返回recovery_required；普通非秘密编辑依旧由来源复核拒绝漂移，不能以此获得恢复成功。完成或明确回滚移除pending后，恢复既有按最新原生归属检查的规则。此保守预约范围后续可在冻结完整非秘密资源身份并验证迁移后收窄，不从当前绑定猜测旧资源。启动恢复会把操作/文件归类为recovery_required；本完成入口只接受原进程running/files_published，不擅自复位中断状态。重启补交仍需从加密恢复点核实原字节、重组目标、复核当前CLI/路径及全部锁后形成明确恢复授权，当前保持失败关闭；通用回滚与通用完成不得冒充项目联合成功。未开放生产IPC，不据此扩大CLI、系统密钥链、Skills目录或跨平台结论。

I301 实施边界澄清与后续（2026-10-27，责任：Agent Dock 开发，P6/P7/P13/P14/M3/M4/M8/M15）：已决议，内容凭据检查施加于冻结快照、Provider 元数据、MCP 非秘密配置及旧归属配置、Prompt 正文和输出文件身份；不能对完成密钥注入的原生配置执行导出禁密检查，否则所有有效 API Key 投影都会误失败。原文件及目标正文始终为后端私有 SecretValue，工具原生认证以既有契约注入；不进入 IPC、日志、导出或操作正文。凭据库存和值、数据库来源在组合前后核对。沿用 Prompt 同步的单项非空/1 MiB、合计 8 MiB/200 项和 i32 顺序范围；不能用窄化转换改变项目顺序，超范围稳定拒绝。旧 Prompt manifest 同时核对整区与各段落摘要，区外字节不计作受管正文；快照路径不属于当前完整文件集或原哈希不符时停止，不忽略跨路径状态。尚待实现：Skills 目录清单/字节、当前 CLI 与实际工具路径授权、全部目标锁及恢复点、文件发布/归属/绑定联合提交、生产恢复界面；纯组合及 I300 登记均不解除这些门禁。此处不新增工具版本或跨平台兼容范围，验收结果见逐项交付记录 I301。

I296 原生项目发布输入缺口（2026-10-26，新发现、待补齐，D03/D06/P13）：I296 发现时 ProjectToolSnapshot 仅包含 Provider 身份/版本及资源绑定，没有 tool_provider_bindings 的默认模型、模型映射和工具专属配置。不能由 Provider 首模型或当前工具映射猜测保存时的项目配置，也不能把模型输入缺失解释为默认不变。原生项目发布开放前，需明确可审查的模型/专属字段快照格式、旧版本缺失策略、修订与冲突决议、导入重关联及精确输入/输出夹具；保持项目原生能力未开放，I296 的通用准备/提交模块继续推进，不因该缺口停止编码。I297 已按 §12.4 补齐选中 Provider 的默认模型/完整映射、绑定启停与顺序、存在性/版本、内部应用回滚及便携版本重映射；旧快照缺失仍表示未记录，不可推断历史。非空工具专属 patch 继续稳定拒绝，原生发布与凭据/多资源联合门禁仍未关闭。

I298 后续原生联合发布边界（2026-10-26，D03/D06/P13/P14，待实现）：现有 ConfigPendingPlan 仍以单个 tool_id 归属，restore_point_repository 按父 pending.tool_id 核对每文件恢复点；项目多工具不能以单个工具代表所有目标，也不能串行调用单资源服务冒充联合提交。开放前须持久化完整目标与逐文件工具身份，明确规范路径归属重叠、每文件加密恢复点、最新 ownership 的读取/更新、部分发布和 SQLite 提交失败恢复；Skills 目录清单及实际字节核对不得以本轮数据库元数据代替。I298 已冻结进程内数据库来源，未登记上述原生 pending、未访问工具路径或密钥链，不授予写入能力；通用编排继续推进。

I299 后续处置（2026-10-26，局部）：父所有者已区分项目/工具，持久文件计划保存真实工具，恢复点、重算、启动归类和加密回滚已按逐文件归属接通；旧单工具调用方已全量适配。本增量只有内部双工具隔离验证，尚未创建生产项目pending或注册项目原生发布入口。仍需将I298冻结来源消费为实际组合投影，登记精确工具/文件授权、完成绑定/ownership/逐文件收据同事务提交及项目原生状态/UI恢复；Skills目录、历史正文恢复和跨设备重关联保持待实现/待核实，不以文件通用回滚代替项目业务完成。

I300 后续处置（2026-10-26，局部）：已把真实项目准备计划与逐文件pending同事务登记，冻结原请求、真实版本、原/有效快照及数据库来源摘要，恢复读取拒绝漂移并保留原状态；合成文件已验证带业务意图的部分发布及加密回滚。该内部登记仅保证来源与文件身份联系，尚未验证每个资源都投影到对应文件，单个工具至少有一个文件不等于资源覆盖完整；实际授权编排必须验证所有所需主/伴随/MCP/Prompt文件及Skills目录，禁止直接凭此登记开放上游请求/凭据投影或调用通用committed。初版冻结哈希拒绝通用重算，后续需专用意图修订事务，不能绕过恢复记录。生产IPC/状态恢复界面和绑定/ownership/实际文件联合提交继续推进。

I234 会话详情删除统一入口（2026-10-25，S9，编码前合同见 §13.2）：详情只携带当前会话 ID 导航到正式独立删除页面，移除原弹窗内直接预览/提交和完成回调。列表选择不作为详情删除输入，断连/工作区忙碌时禁用；实际预览、二次确认、原 UUID/摘要登记、结果未知和原 ID 恢复沿用 I179/I233。取消或仅导航不写入，删除范围仍受 D14 限制，真实桌面/跨平台单独验收。

I233 会话删除提交归属隔离（2026-10-25，S9，编码前合同）：沿用 I179/D14 的索引删除、原 UUID 和范围摘要合同，不扩大原始文件、缓存或用量删除范围。断连、选择/范围变化、原操作地址变化与卸载使旧提交代次失效，旧成功、错误和 finally 不得覆盖新预览/收据或提前释放新任务忙碌状态；仅登记本次 operationId/摘要的内部地址更新不得使正在提交的原任务失效。提交期不发出并行的入口状态读取，完成后按原请求核对持久收据；响应丢失仍只读核对，不自动重复删除。失败后的重读必须属于原页面和请求，无收据且摘要一致才允许再次二次确认使用原 ID。浏览器显式 IPC 替身只验证页面状态机，真实 Tauri、SQLite 和跨平台联合单独记账。

I232 会话索引终态与持久收据核对（2026-10-25，S1/U1，编码前合同）：沿用 session_index/session_index_status 的原操作 ID、来源、工具及结果验证，不增加命令、迁移、依赖或原生兼容范围。解析失败可能已原子提交有效前缀并返回失败收据；前端不得将 error 或 missing 结果描述为索引完成。调用失败后只读核对当前原操作一次，明确区分已核实失败、已取消、已提交结果与仍未知状态，不自动重发、不自动续批。收据中的错误偏移、已提交字节和新增事件保留并展示，失败收据须在重新进入页面时仍明确可见；缺失来源提示重新发现，不冒充无待处理批次。确认重试仍沿用既有失败原 ID/新批次语义；取消不撤回既有提交，原子提交阶段不强行中断。仅在原实例和原来源仍有效时更新结果与忙碌状态；浏览器替身和类型检查不提升真实 Tauri/原生日志与跨平台整项验收状态。

I231 会话日志发现状态与重试（2026-10-25，S1，编码前合同）：沿用只读 `session_discover`、已核实版本/平台与现有索引独立路由，不新增命令、迁移或依赖。日志发现首次读取、重读、失败与成功空结果必须区分；首次失败不显示尚未发现日志，重新发现失败保留原列表但明确标为上次成功结果，并禁止使用尚未重新核实的记录进入索引。发现读取使用独立忙碌状态及同步重复请求门禁，不阻止无关的会话查询；全局刷新使旧发现成功、错误和 finally 失效，单独发现失败不误报整个工作区离线。失败在既有第三方 shadcn/ui Alert 中原入口重试，过长错误和路径不得撑出页面，现有工具归属和后端安全检查不变。真实 Tauri/文件系统未验证时单独标记，不以浏览器显式 API 替身提升 S1 整项状态。

I230 实测补充（2026-10-25，编码前追加）：会话查询浏览器审计发现全局提示沿用 Alert 的 w-full 并额外设置左右 margin，在 768 px 工作区撑出页面。仅在工作区有左右外边距的 Alert 覆盖为 w-auto；可变长度提示文本允许收缩和断词，保留第三方组件、原有关闭按钮及反馈内容。主区域 aria-busy 同步当前会话读取，不改其他模块的业务状态。

I230 会话列表查询状态与分页重试（2026-10-25，S2，编码前合同）：沿用现有 `session_search`、列表分组、筛选匹配语义和后端分页，不新增命令、迁移、依赖或原生写入。列表首次读取、提交查询、读取更多与失败必须明确区分，只有成功且结果为空时显示无结果；新查询期间或失败后保留的旧列表明确为上次成功结果，不能声称符合尚未成功的筛选条件。搜索失败保存原请求条件供显式重试，分页失败保留已有结果、选择与原游标；同一读取请求禁止同步重复提交，追加结果按会话 ID 合并，避免分页期间重复记录产生重复卡片或选择计数。页面卸载及刷新使旧成功、失败和 finally 失效；会话读取忙碌独立于其他后台读取，避免其他任务结束提前启用会话操作。来自导航的会话 ID 条件须在筛选表单展示并与查询一致。使用既有第三方 shadcn/ui Alert、Button 和状态语义，不把浏览器替身作为真实 Tauri 验收。

I227 会话稳定分组与项目名称（2026-10-25，S10，编码前合同）：沿用会话查询/详情只读链路，在 Repository 读取会话时按已索引 project_id 关联当前 projects.name，返回可空 projectName，不从项目列表分页推断名称、不回写或重新猜测项目归属。项目改名在下次会话读取时生效，悬空项目引用保留原 ID 并明确不可用。前端仅对当前筛选已加载的会话分组，数量标注已加载且分页追加后重算；不宣称全索引组数。项目、稳定目录、历史仅有路径及完全未知分别使用不同键空间，优先 project_id，再 directory_id，再非空历史路径；同名项目、同路径不同目录 ID 不合并，同目录 ID 不因展示路径差异拆组，同组代表路径取确定的字符串最小值。项目组展示名称及 ID，目录组展示路径及稳定 ID；无项目无目录、缺失名称或时间均明确提示。日期使用 D15 的 UTC 日边界、有效日期倒序、未知时间置后，组内维持后端结果顺序；项目/目录组按展示名和稳定键排序。分组标题的可访问关联使用 React useId 与组序号，不将原始路径或名称拼进 DOM ID。使用现有第三方 shadcn/ui 及主题令牌，不新增命令、迁移、依赖或文件访问；项目筛选候选完整性属于 S2 后续范围，本条不将其报告为已完成。

I228 会话项目独立候选与项目搜索修复（2026-10-25，S2，编码前合同）：复用 `api.projects` → `project_list` → `ProjectService::list` → `Database::list_projects` 只读链路，会话筛选独立持有项目查询、候选和游标，不再复用项目管理页列表。Repository 将可选精确项目 ID 与可选文本条件以 AND 组合，修复 ID 为空时文本条件恒真的错误；文本按 SQLite lower/instr 匹配名称或目录的字面子串，保留现有大小写边界，不宣称 Unicode 全量大小写折叠。空查询返回全部，按 name/id 排序，沿用 1～200 条 offset 分页；并发新增、删除、改名可能导致跨页遗漏，客户端按项目 ID 去重，可重新查询取得当前结果，不宣称键集或快照一致性。前端使用现有第三方 shadcn/ui 搜索、加载更多、数量、无结果及错误重试；候选显示名称、目录和完整 ID 区分同名项目。搜索及分页不改变会话筛选或自动提交，列表外已选身份与名称保留，只有用户选择和提交后才检索会话；失败保留上次候选，过期、断开与卸载请求不得覆盖新结果。无新命令、依赖、迁移或原生写入，不重新推断会话归属；候选只包含已保存项目，悬空历史归属不伪造为可用项目。

I229 长会话定位、折叠与搜索错误（2026-10-25，S4/S5，编码前合同）：保留现有 `SessionViewer`、50 条展示分页、`session_messages` 的 200 条后端读取及工具事件/步骤契约，不新增接口、迁移、依赖或文件访问。事件展开覆盖按消息 ID 存于当前详情页，虚拟卸载、分页及筛选后重现时保留，全部展开/折叠显式清除覆盖，切换会话或卸载不继承。虚拟列表的当前页切片稳定化，只有当前页首事件变化时重置位置；复制/恢复/导出等无关状态以及当前页外追加事件不重置滚动。大纲及步骤跳转统一按已加载匹配列表确定页码、展开目标，并在当前布局与 ResizeObserver 高度测量更新后重新定位；挂载后的焦点和可见目标一致，用户开始滚动/指针或键盘交互可取消待定位任务，旧任务在页面或会话切换后失效。搜索读取失败在页内显示 shadcn/ui destructive Alert 和原条件重试，加载中/失败不显示无匹配，只有成功空结果显示为空；加载更多失败保留候选及游标以便原页重试，修改条件或切换会话使旧成功/错误失效。搜索结果数量明确为已加载匹配，保留还有更多提示，不把局部页解释为全量总数；不扩展搜索匹配语义、来源版本或全索引大纲能力。

I187 路由状态与重启提示（2026-10-21，A6，编码前合同）：路由页只显示 `ToolBindingView.nativeProjectionPending`、`restartRequired` 和运行状态等后端权威字段；内部模式提交后明确显示“待原生投影”，不能推断工具已生效。`restartRequired=true` 时提示对应工具契约要求重启，并指向工具配置页重新确认；没有值时显示未知，不补造重启结论。Claude Code 2.1.220 与 Codex 0.162.1 的 Aggregation 仍返回契约不支持，状态提示不开放原生模型目录或投影；真实Tauri/WebView重启前后联合仍待验收。

I188 聚合内部模型目录预览（2026-10-21，A1/A3，编码前合同）：在 `/routing/aggregation` 页面基于同一 `RoutingAggregationView.memberList` 的已启用、已核实且具备路由资格成员，按模型 ID 去重并显示成员归属；重复模型只作为内部预览信息，不改变 I185 的默认模型/别名路由选择。没有可用成员时显示明确空状态，列表必须可滚动且不把模型数量或预览内容写回原生工具配置。页面明确标注该目录属于 Agent Dock 内部数据，不等同于 Claude Code/Codex 原生模型目录；未核实的原生投影、工具重启和外部版本能力继续保持 unsupported/待验证。

I189 聚合页错误反馈组件统一（2026-10-21，A3/A6，编码前合同）：聚合成员页的工具不支持和读取/保存失败状态使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现；保留原错误文本、操作门禁和草稿，不将失败状态写入配置或转换为成功。错误内容允许换行，状态使用 `role=alert`，与其他独立路由保持一致。

I190 Provider 直连错误反馈组件统一（2026-10-21，P6/P14，编码前合同）：Provider 直连页的待恢复门禁、提交失败、原操作状态不可读和错误码使用第三方 shadcn/ui `Alert` 分层呈现；保留原操作 ID、回滚入口、重试查询和敏感信息脱敏，不把失败或未知状态显示为已发布。

I191 工具配置与固定目录错误反馈组件统一（2026-10-21，P6/P8/T15，编码前合同）：通用工具配置对话框的差异预览失败、配置发布失败，以及设置页固定目录打开失败使用第三方 shadcn/ui `Alert` 分层呈现；保留哈希/CAS、加密恢复点、原子发布和目录命令的原有门禁，不把失败状态转换为成功。

I192 路由详情独立读取与错误反馈（2026-10-21，R6/R7/U6，编码前合同）：路由详情页的 Provider 健康状态和请求日志分别发起只读查询，使用 `Promise.allSettled` 隔离失败边界；任一查询失败时保留另一查询已成功的数据，并分别以第三方 shadcn/ui `Alert` 显示错误。健康状态刷新、日志筛选和分页不改变既有查询代次、脱敏字段、熔断重置和未知值语义；读取失败不得显示为空列表或成功。

I193 编辑路由错误反馈组件统一（2026-10-21，P1/P13/M1/M8，编码前合同）：Provider、项目、MCP 和 Prompt 独立编辑路由的精确读取失败与保存未确认状态使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现，并保留草稿、原操作 ID、CAS 冲突和重新加载入口。该组件改动不改变保存请求、密钥链、原生投影或回滚边界，失败和未知结果不得显示为成功。

I194 Provider 预设添加失败反馈（2026-10-21，P2，编码前合同）：内置 Provider 预设对话框保留模板搜索和显式添加操作；添加请求失败时保持对话框和用户筛选状态，在对话框内使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 显示错误，不将失败转换为 Provider 已创建。成功仍只追加后端返回的 Provider，并保持凭据不随模板写入和原操作幂等边界。

I195 凭据与 Skill 绑定编辑反馈组件统一（2026-10-21，P12/M1/M12/M16，编码前合同）：Provider 凭据、MCP 凭据两个密钥链编辑弹窗以及 Skill 绑定独立编辑页的读取失败、保存未确认、恢复失败和成功反馈使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现。错误状态使用 `destructive` 变体并保持原文换行，成功或重新读取使用普通 Alert；凭据正文、操作 ID、草稿、CAS、原 ID 重试和离页保护语义不变，失败与未知结果不得显示为成功。该增量只调整反馈呈现，不扩大密钥链、原生工具投影或跨平台兼容范围。

I196 用量明细首字节字段展示（2026-10-21，U3/R7，编码前合同）：用量页请求明细在每条上游尝试的耗时旁显示该尝试的首字节耗时；最终尝试继续单独显示包含重试等待的完整请求耗时和完整请求首字节耗时。可空字段继续显示“未知”，不以零替代缺失值，不改变 SQLite 统计口径、请求详情路由或敏感信息脱敏边界。该增量只补齐前端可见字段，不扩大外部日志或协议兼容范围。

I197 会话恢复命令复制失败保留可执行内容（2026-10-21，S8，编码前合同）：会话查看器在后端已核实恢复命令后先保留命令收据，再尝试写入剪贴板；浏览器/WebView 剪贴板不可用或权限拒绝时，仍显示经过后端版本与会话归属核对的命令，并使用第三方 shadcn/ui `Alert` 明确提示手动复制。不会把剪贴板失败误报为恢复命令生成失败，也不会绕过原有工具版本、目录和会话标识校验。

I198 请求详情输出速率展示（2026-10-21，U3，编码前合同）：`usage_request_detail` 在同一 SQLite 只读快照内按逻辑请求汇总所有尝试的已知输出 Token，并使用唯一最终尝试的完整请求耗时计算 Token/s；任一尝试缺少输出用量、没有唯一终态或完整耗时不可用时返回空值。前端请求详情显示该字段并保留“未知”语义，不从单次尝试或零值推断速率。

I199 用量趋势指标展示（2026-10-21，U2/U3/U5，编码前合同）：用量页按 UTC 日期趋势表展示后端已计算的失败率、缓存命中率、平均完整请求耗时、平均首字节耗时和输出速率，并保留有效样本不足时的“无有效样本”或“未知”语义。表格仅消费 `UsageTrendPoint` 已有字段，不改变统计查询、样本分母、归档口径或请求明细；窄屏通过表格内部滚动查看，不截断指标或将缺失值转换为零。

I200 Skills 工具同步状态反馈（2026-10-21，M12/M16，编码前合同）：Skills 工具同步页的加载、轮询、发布、恢复和取消错误使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现；成功收据与恢复完成使用普通状态 Alert，失败或状态不可读使用 destructive Alert 和 `role=alert`。保留原操作 ID、结果未知、取消、回滚和恢复门禁，不把异常转换为已提交，也不改变原生文件发布或密钥链边界。

I201 Skills 安装恢复状态反馈（2026-10-21，M9/M11/M16，编码前合同）：Skills 安装恢复面板的读取、旧备份清理和安装恢复结果使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现；成功、部分清理和失败分别保留原文及现场状态，失败使用 destructive Alert 和 `role=alert`。不清除待恢复记录、不改写操作 ID，不改变文件哈希核验、恢复、清理或取消边界。

I202 导入暂存状态反馈（2026-10-21，M16，编码前合同）：导入暂存页的列表读取、操作查询、清理/恢复执行和刷新失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现；取消登记等非错误反馈使用普通状态 Alert，失败使用 destructive Alert 与 `role=alert`。保留原操作 ID、结果未知、取消和恢复语义，不改变暂存清理状态机、文件核验或原子提交边界。

I203 同步目标状态反馈（2026-10-21，T3/T4/M16，编码前合同）：同步目标列表读取失败和删除失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现，错误使用 destructive Alert 与 `role=alert`；保留凭据清理、操作 ID、外部远端不受影响及结果未知语义，不改变 WebDAV/S3 连接检查或同步状态机。

I204 便携快照过期反馈（2026-10-21，T3/T4/M16，编码前合同）：便携导出清单、快照预览和导入预览过期提示使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 与 destructive 变体呈现，并保留原确认/导入禁用门禁；不延长过期时间、不复用旧摘要、不改变快照哈希、凭据确认或双向同步状态机。

I205 Provider 网络安全测试夹具（2026-10-21，R2/R7，编码前合同）：Windows 非阻塞监听器接受的测试连接在设置读超时前显式切回阻塞模式，避免 `WSAEWOULDBLOCK` 将代理隔离、固定 Host 解析和禁止重定向的安全断言误判为失败；仅修正测试夹具，不放宽生产网络、代理、重定向或地址校验边界。

I206 路由恢复错误反馈（2026-10-21，R3/R4，编码前合同）：路由恢复页的操作地址、待完成记录、监听状态、回滚进度和原操作查询失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 分层呈现，并保留原错误文本、操作 ID、回滚确认和结果未知语义；不改变路由恢复状态机、工具文件恢复或监听服务边界。

I207 配置表单校验反馈（2026-10-21，P1/M1/M8，编码前合同）：Provider、MCP 和 Prompt 编辑表单的客户端校验错误使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 与 destructive 变体呈现，保留字段草稿、错误文本和离开保护；不改变请求校验、凭据输入或保存 API。

I208 同步凭据状态反馈（2026-10-21，T3/T4/M16，编码前合同）：同步目标保存失败和同步凭据读取、恢复、保存及未保存离开提示使用第三方 shadcn/ui `Alert`；失败使用 destructive 变体，成功反馈使用普通状态语义；保留原操作 ID、凭据句柄清理、重试、恢复和草稿保护，不改变系统密钥链写入及同步目标后端状态机。

I209 路由故障转移队列错误反馈（2026-10-21，R5，编码前合同）：故障转移队列读取、Provider 搜索、队列保存和默认 Provider 切换失败统一使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 与 destructive 变体；保留队列草稿、CAS 请求和排序/切换边界，不改变路由选择或后端状态机。

I210 Prompt 来源重新导入反馈（2026-10-21，M8/M16，编码前合同）：Prompt 来源审查独立路由的无效操作地址、来源预览/重新导入失败和持久状态不可读统一使用第三方 shadcn/ui `Alert`；成功反馈使用普通状态语义，失败使用 destructive 变体，保留原操作 ID、来源哈希核对、预览草稿和状态刷新边界。

I211 Prompt 原生导入反馈（2026-10-21，M8/M16，编码前合同）：Prompt 原生导入独立路由的无效操作地址、文件发现/接管失败和持久状态不可读统一使用第三方 shadcn/ui `Alert`；成功反馈使用普通状态语义，失败使用 destructive 变体，保留原操作 ID、文件哈希与版本核对、原生恢复入口和预览草稿边界。

I212 MCP 原生导入反馈（2026-10-21，M1/M12/M16，编码前合同）：MCP 原生导入页的预览过期、文件预览/导入失败、恢复记录与终态读取失败统一使用第三方 shadcn/ui `Alert`；成功反馈使用普通状态语义，取消确认和恢复状态按语义区分，保留凭据清理、原操作 ID、预览暂存和结果未知边界。

I213 远端完整快照上传反馈（2026-10-21，T3/T4/M16，编码前合同）：远端完整快照上传页的目标/任务读取、清单审查、远端版本读取、上传、取消与恢复失败统一使用第三方 shadcn/ui `Alert`；过期审查使用 destructive 变体，成功和取消登记使用普通状态语义，保留原操作、远端版本条件和恢复边界。

I214 远端快照读取反馈（2026-10-21，T3/T4/M16，编码前合同）：远端快照来源页的目标读取、远端版本审查、归档下载/校验、取消失败和审查过期统一使用第三方 shadcn/ui `Alert`；成功读取和取消登记使用普通状态语义，保留远端哈希/大小校验、导入预览衔接和取消边界。

I215 便携快照导入反馈（2026-10-21，T3/T4/M16，编码前合同）：便携快照导入与双向同步页的待处理任务读取、预览/审查/执行/恢复/放弃/取消失败统一使用第三方 shadcn/ui `Alert`；成功收据、取消登记和恢复完成使用普通状态语义，保留预览过期、逐项选择、凭据关联和原操作恢复边界。

I216 会话筛选校验反馈（2026-10-21，U1/S1，编码前合同）：会话筛选页的日期范围校验错误使用第三方 shadcn/ui `Alert`、`AlertTitle` 和 `AlertDescription` 的 destructive 变体呈现；保留原错误文本、日期输入的 `aria-invalid`/`aria-describedby` 关联和查询请求边界，不改变会话索引、分页或统计口径。

I217 完整快照预览反馈（2026-10-21，T3/T4/M16，编码前合同）：完整快照预览页的状态轮询不可用、文件读取、差异筛选和预览清理失败使用第三方 shadcn/ui `Alert` 分层呈现；成功校验、取消登记和结果清理保持普通状态语义，保留预览过期、哈希核对、取消和只读边界。

I218 项目快照编辑校验反馈（2026-10-21，P4/M15，编码前合同）：项目快照名称/相对目录校验和工具快照采集失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 的 destructive 变体呈现；保留目录安全规则、草稿脏状态、采集状态和保存门禁，不改变项目快照或版本冲突处理。

I219 完整快照导出反馈（2026-10-21，T3/T4/M16，编码前合同）：完整快照导出的状态轮询不可用、清单生成/下载失败和取消未确认使用第三方 shadcn/ui `Alert` 分层呈现；成功生成、下载交接和取消后丢弃使用普通状态语义，取消错误优先保留，保留内容摘要、凭据排除检查、过期确认和结果未知边界。

I220 Skill 绑定校验反馈（2026-10-21，M9/M12/M16，编码前合同）：Skill 工具绑定的受控相对路径校验和重复绑定校验使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 的 destructive 变体呈现；保留工具/路径锁定、草稿脏状态和同步发布门禁，不改变 Skill 绑定或原生同步 API。

I221 GitHub Skill 安装状态反馈（2026-10-21，M9/M10/M11/M16，编码前合同）：GitHub Skill 安装页的后台状态不可确认和安装失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 的 destructive 变体呈现；保留仓库/分支/树 SHA/目录核对、操作归属、取消、恢复和重试边界。

I222 ZIP Skill 安装状态反馈（2026-10-21，M9/M11/M16，编码前合同）：ZIP Skill 安装页的后台状态不可确认、文件读取、目录校验和安装失败使用第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 的 destructive 变体呈现；保留 ZIP 格式/大小/路径检查、操作归属、取消、恢复和重试边界。

I223 models.dev 价格导入状态反馈（2026-10-21，U4/U5/P1，编码前合同）：models.dev 价格预览/导入页的成功预览保存、原任务收据核对和取消登记使用第三方 shadcn/ui 普通 `Alert` 呈现；失败仍使用 destructive Alert，保留来源摘要、逐项选择、用户价格保护、原操作 ID 和结果未知边界。

I224 退出前路由恢复失败反馈（2026-10-21，R3/R4/P6，编码前合同）：应用退出前路由恢复失败在 Dialog 内使用第三方 shadcn/ui destructive `Alert` 分层呈现；保留恢复意图、等待窗口、重试恢复、强制退出和下次启动恢复边界，不改变关闭拦截状态机。

I225 路由页面错误边界反馈（2026-10-21，P6，编码前合同）：懒加载或页面渲染失败边界使用第三方 shadcn/ui destructive `Alert`、`AlertTitle`、`AlertDescription` 呈现，并保留页面重新加载入口和未提交草稿不自动发布语义；不改变 React Router 路由卸载、重置和错误捕获范围。

I226 会话目录全量索引候选（2026-10-25，S2，编码前合同）：新增只读 `session_directories` 命令，按页面→类型化 API→Command→SessionService→Repository 查询全部已索引会话的稳定目录 ID、代表路径和会话数量，独立于当前会话分页及其他筛选。仅包含同时具备非空目录 ID 和路径的记录，同 ID 合并且以 SQLite MIN 路径确定展示名；缺失身份不猜测。目录文本采用 SQLite lower/instr 字面子串匹配（ASCII 忽略大小写，中文原样匹配，通配符无特殊语义），最多 200 字符且拒绝控制字符；按稳定目录 ID 的 BINARY 顺序做键集分页，每页 1～200 项，游标为上页末 ID。候选为实时索引视图，不承诺跨分页数据库快照；并发删除不复活记录，新插入且排在游标之前的目录通过重新查询获取。前端使用第三方 shadcn/ui 输入、选择、按钮与错误反馈，支持独立搜索/加载更多/重试，保留筛选外的已选目录身份和名称；过期异步响应不得覆盖新查询，卸载后丢弃结果。无新增迁移、文件访问或凭据输出，不改变原有会话目录 ID 精确匹配语义。

I186补充激活边界（编码前）：从其他内部模式进入Aggregation时必须读取已保存启用默认聚合成员，核对Provider资格、凭据pending和别名冲突，同事务更新current_provider_id和route_provider_id；没有有效默认项则拒绝，不沿用Routing默认项。仅Claude Code/Codex可进入此内部模式，完成原ID收据仍优先重放，原生投影状态仍为待处理。

I186 聚合成员事务与独立管理页（2026-10-21，A3/A4/M16，编码前合同）：新增仅Claude Code/Codex的数据库成员管理，不开放原生模型目录、网络请求或文件投影。输入operationId、工具、路由配置版本、可缺失的工具绑定版本、最多200个唯一Provider及各Provider版本/启用值、可空默认Provider和确认；读取返回同一事务快照的配置、成员、默认项、内部模式及绑定版本。配置版本与既有队列/策略共用，绑定版本另做CAS，避免已切默认的旧草稿覆盖新状态；完成收据优先重放。每个启用成员必须已启用、资格/核验通过且无凭据pending；有启用成员则默认必须属于其中，无启用成员则默认为空；处于Aggregation模式必须保留启用默认项，删除最后默认前退出聚合或同事务选替代项。被别名引用的成员不得移除或禁用，先显式删除别名；默认原始模型与既有别名重名按I185拒绝。原生接管或工具凭据待恢复时停止写入。成员/默认/配置版本与结果同事务提交，处于Aggregation时同步当前和路由Provider并递增绑定版本；其他模式不改变模式、直连或Routing默认项。失败整事务回滚，保留failover成员、健康和既有别名；无自动删别名或重分配。前端使用真实shadcn/ui和TypeUI原则，新增/routing/aggregation独立Hash路由、明确内部配置状态、分页搜索/添加/启停/移除/默认选择/保存、二次确认和未保存草稿守卫；相同内容失败重试沿用原operationId，改变内容后生成新ID。别名编辑器迁至此页且候选仅为已启用合格聚合成员；故障转移页默认选择仅服务Routing。隔离SQLite覆盖CAS/重放、默认替代/引用、资格/pending、命名冲突、故障回滚和重开；浏览器替身交互与布局另记，不当作真实桌面/CLI验收。A1原生模型目录与A6版本重启提示继续实施。

I185 聚合模型归属与默认项冲突（2026-10-21，A2/A4/A5/A7，编码前合同）：修正既有数据库选择器，不开放未经核实的原生模型目录或工具投影。Routing只使用原始请求模型及failover成员，不解析聚合别名；Aggregation仅限目标工具Claude Code/Codex、无排除重试列表且存在唯一启用默认成员。无别名请求只允许默认Provider承接原始模型ID，默认项缺模型、禁用、资格失效、待凭据恢复或熔断时明确失败，不跨成员猜测；显式别名只命中其启用聚合成员和实际模型，失败不读取其他聚合或failover成员。默认原始模型ID与别名重名时返回path_conflict，不按健康状态选择某一种含义；历史冲突运行时也停止。保存别名、切换默认Provider及编辑默认Provider模型时在同一事务内检查此命名空间冲突；拒绝前不变更绑定、别名、模型、版本或收据；完成原ID收据优先重放且不重分配既有别名。别名目标有凭据pending时停止新增/编辑；原生接管未结束时禁止变更别名。通过隔离SQLite测试默认失效、成员/模型/模式隔离、重名/回滚、CAS/幂等及重开稳定性，真实回环HTTP验证请求模型/实际上游模型/Provider日志和故障不转移。A1原生模型目录、A3成员编辑产品入口与A6真实重启提示仍须后续继续实现，生产工具契约维持当前状态，真实账号/CLI/Tauri/跨平台另行验收。

I184 Chat 非流式发布边界（2026-10-21，R2/R5/R7/R8，编码前合同）：复用现有非流式读取/转换分支，使原生Chat同样在10MiB累计限制内读取至EOF、通过现有ChatUsageObserver的身份/choices/finish_reason/用量校验后才发布HTTP成功响应；成功时保持原始字节及未知字段，不重建正文。不新增消息内容兼容声明，未覆盖结构仍按原观察器边界处理。JSON中非null error明确失败，原始错误不返回或写日志；畸形/截断/超限返回稳定脱敏502，读取超时或传输错误为504且结果未知，停服取消返回503。非流式读取按每个非空网络块刷新空闲计时，同时受原始逻辑请求总预算约束，不把持续小块传输误当无限预算。共用非流式分支由持有日志生产者的独立任务执行，客户端断开/停服取消读取并记录cancelled，避免handler future销毁时漏日志；日志及探测许可释放后排空。响应已来自上游，不因尚未向客户端发布而重新请求/切换Provider。合成HTTP测试验证原始字节/未知用量、稳定错误/脱敏/界限、双候选幂等契约不重试、取消/停服释放及SQLite归属；原生Responses与跨协议普通响应回归，真实账号/SDK/桌面/跨平台另行验收。实施与结果另记。

I183 Chat 流式选项与终止反馈（2026-10-21，P4/R2/R5/R7/R8，编码前合同）：在既有ChatUsageObserver内复用有界CR/LF组帧、身份、choices和用量校验，增加只发布已校验完整data事件的路径；内部观察用量与客户端是否接收用量分开，客户端include_usage默认false，true时用量事件choices=[]且其余事件usage=null。不强制向同协议上游添加未请求选项；跨协议只转换include_usage，不将Chat stream_options转发给Anthropic/Responses/Gemini，include_obfuscation等没有等价语义时拒绝。stream_options为null视为未指定；实际对象仅在stream=true时允许、字段和布尔类型先校验；同协议仅接受已核实的include_usage/include_obfuscation选项。终态[DONE]先由观察器记账，待上游EOF及全部结束校验通过再向客户端发布，防止同包或后续畸形事件出现在成功标记之后；上游终态后不关闭连接仍受原空闲/总超时。错误、截断、超时和停服输出Agent Dock明确声明的Chat SSE扩展data:{error:{type:"agent_dock_error",code,message常量,param:null},request_id}，不附[DONE]、不回显上游原文，不冒充OpenAI官方已核实的错误事件；客户端取消保持结果未知且不重试。原生Responses继续I80专用格式；非流式、资格、凭据、重试及费用口径不扩大。I182空tool_calls仅在同时缺少正文时拒绝，有正文的空列表保持可转换。以真实回环HTTP验证四上游、用量开关/未知、错误脱敏、分片、取消、超时、停服和SQLite记录；真实SDK/账号/桌面/跨平台另行验收。实施与结果另记。

I182 Chat→Responses 消息与输出转换（2026-10-21，P4/R2/R8，编码前合同）：在既有 adapters 与真实路由调用链内补齐，不改变原生 Responses 入站 I80、网络资格、认证、重试和计价边界。Chat system/developer/user/assistant 文本映射 EasyInputMessage；数组文本转 input_text，user 图片转 input_image 并保留 URL/data URL 和 detail。assistant 正文与 function_call 分离，不将 tool_calls 夹带进消息；工具结果仍仅支持字符串。name、音频、文件、历史 refusal 等未核实消息语义明确拒绝，不静默丢失。response_format 的 text/json_object/json_schema 转 text.format，schema 的 name/description/schema/strict 原义保留；未知字段或类型拒绝。JSON 与 SSE 支持 refusal，正式 message added/content part/text delta/done 事件不误拒绝；incomplete(max_output_tokens/content_filter) 分别映射 length/content_filter，未知终态失败。用量保持既有缺失为未知规则，不补造缓存或推理分类。使用 OpenAI Docs 官方文档索引核对 responses-vs-chat-completions、structured-outputs、Responses streaming-events（直接网页访问403单独记录），以固定夹具和真实本机HTTP上游验证，不据此开放未知生产资格或宣称真实账号/所有协议组合通过。实施与验证另记。

I181 models.dev 价格导入持久收据与独立路由（2026-10-21，U10，编码前合同）：沿用已核实固定 HTTPS 来源、32 MiB/30秒边界、四类精确纳美元价格、用户价保护、同模型单来源、最多1000项及整批事务；复杂计价仍按I08拒绝。新增pricing_import_preview_status和pricing_import_status，只读SQLite单快照，不下载、不读取当前价格或密钥链；严格核对UUID v4、config_publish/app归属、committed/completed、无错误/文件/进度，以及预览来源/哈希/候选唯一性和导入原请求/结果。新导入将version=1、完整原选择请求与结果同事务保存；原ID只有完整相同请求才可幂等重放，旧无请求记录仅只读。独立/usage/pricing/import替代导入弹窗，下载前登记previewId、提交前登记operationId；刷新/深链接只查询，不隐式联网或导入。响应未知先查原ID，仍持冻结原选择且无收据才允许明确确认同ID重试；无原选择不推断授权。下载可请求取消，预览完成/原子提交不可强断；迟到响应不得覆盖新任务，选择离页提示，提交期间阻止离页。结果绑定原预览来源摘要，不用当前价格猜测成功，后续价格变化不影响收据。直接使用第三方shadcn/ui和TypeUI原则，实施结果、替身与真实环境证据分开登记，U10整项状态不因本增量提升。

I180 自定义模型价格持久收据与独立路由（2026-10-21，U9，编码前合同）：延续全局默认价、Provider逐项覆盖/空值回退、明确免费0及历史价格快照不重计的既有规则；不扩展models.dev导入协议或外部联网。pricing_update保留原接口，新增version=1/pricingRequest原补丁到既有requestHash/result收据，与价格CAS更新同事务；原ID重放先验证config_publish归属/committed终态/无pending文件、版本、请求摘要、模型身份、实际价格和修订，再核对完整原补丁。旧无原请求记录仅可只读，损坏或不一致拒绝；不得从当前价格推测原保存成功。新增pricing_update_status(operationId:UUID v4)，同一只读SQLite快照返回原请求和持久结果，不读外部配置、网络或密钥链，后续价格或Provider被修改/删除不影响原收据查询。独立/usage/pricing承接模型及Provider范围读取、精确nano-USD编辑和明确保存确认；输入最多9位小数，界面拒绝超安全整数，空值与0分别显示，来源与生效回退明确，读取错身份/迟到结果不得进入编辑。保存冻结原请求并先登记operationId，刷新/深链接仅查原收据，原页面响应未知不丢草稿、不自动换ID；先查原ID，无收据时只有仍持有冻结原补丁才可明确确认原ID重试，重新进入无原补丁不猜测授权。原ID完成收据只读，准备下一次编辑须重新读取当前版本并新ID；保存期间阻止离页/关闭，草稿离页提示。直接使用第三方shadcn/ui与已读取TypeUI原则，实施及验证另记，不以替身提升U9整项验收。

I179 会话删除确认、原请求收据与独立路由（2026-10-21，S9，编码前合同）：沿用 D14 当前只删除 SQLite 会话/消息索引的边界，不删除原始日志、缓存、request_logs 或 usage_dedup；source_files 仅扩大同来源索引范围并重置游标，不授权原文件删除。预览在同一 SQLite 只读快照计算实际会话/消息/来源数与范围摘要，拒绝重复、空或超过200项会话 ID。删除执行在既有 IMMEDIATE 事务核对范围摘要、删除索引、可选重置游标、写入绑定原请求与真实计数的版本化收据并提交；相同 operationId 只有相同规范化会话集合、范围及摘要才能返回历史成功，错类型/owner/请求/状态/损坏或缺失收据均拒绝。旧版仅含结果而缺原请求的操作保持只读历史，不推断请求或重新删除。新增 session_delete_status(operation_id)，只读单快照查询原请求、预览及终态结果；not_found 只说明未发现已提交收据，不等于删除成功。独立 /sessions/delete 从列表携带最多200项选择，展示实际数量/来源与保留项，二次确认后提交；先在地址栏登记 operationId 与原范围摘要，刷新/重进只查询，不自动删除。响应未知先核对原ID；原ID没有收据且重新读取预览仍匹配原摘要时才可再次明确确认重试，范围变化或无法核对时停止，准备新预览须使用新操作ID。提交不可强行取消或离页；明确草稿离页提示。页面直接使用第三方 shadcn/ui 与现有 TypeUI 原则，不把替身或接口返回当作全部删除验收。原始文件/缓存/统计删除等剩余D14产品范围继续待决，实施与验证另记交付记录。

I178 会话索引持久任务与独立路由（2026-10-21，S1/U1，编码前合同）：复用现有 session_index 的逐批事务和原操作 ID，不改变原生版本、正文安全检查及只读文件边界。新增 session_index_status(operation_id) 与 session_index_latest(tool_id, relative_path)，仅从 SQLite 同一只读快照查询受管操作、文件/工具身份、原结果和通用状态；latest 优先返回同工具同来源仍活动的批次，再按 SQLite rowid 登记顺序选择最近任务，不受时钟回拨影响；同来源活动任务在 IMMEDIATE 事务内串行登记，新 ID 和已运行原 ID 均不能并发启动，其他工具同路径也阻止登记，终态原收据仍可幂等读取。LockBusy 与 OperationIdConflict 不得将另一个调用正在处理的原任务标记失败，只有无收据 failed 可在清除旧错误/完成时间后原 ID 重试，completed 缺失收据拒绝重启，任意操作类型/归属/损坏游标/错配结果拒绝，查询不读取外部日志、CLI 或密钥链。独立 /sessions/index 承接文件选择，刷新/深链接只读，不隐式重试；最近活动或读取失败阻止新提交。用户明确确认后沿已有逐批接口索引至当前文件末尾，每批新 UUID 登记在地址栏，重新进入后仅核对当前/最近原批次。响应未知停止自动续批，先查原 ID；原批次完成且有下一批时才能明确继续，不完整末行无新增事件且游标不再前进时停止等待；控制记录推进游标时仍可处理下一批。无收据的中断失败可明确确认后原 ID 重试，已取消或已终态结果不得复用为新写入。取消先停止后续批次，再申请取消当前可取消批次，原子提交不能强行中断。状态/结果核对包含原工具、来源、操作 ID、终态、事件数和字节偏移；不一致停止，草稿离页提示，正在提交阻止离页，已接受任务状态重进不自动执行；已完成页面可准备重新扫描，但须再次明确确认并使用新操作 ID，离页后取消回执不得覆盖新的来源/操作。前端直接使用第三方 shadcn/ui，沿用本地 TypeUI Fundamentals，不将进度或历史记录当作原生读取成功。

I177 实施结果（2026-10-21）：usage_request_detail 已沿类型化 API/Tauri/Application/Repository 接通，单只读 SQLite 快照查询现存逻辑请求尝试，无新依赖或迁移；独立 /usage/requests/:attemptID 从正式用量和路由日志进入，跨 Provider 重试不受原筛选裁剪。新增数据库 5 项、usage_ 关联回归 39 项（含新增 5 项）、生产 Axum/上游回环 HTTP 故障转移日志与详情联合 1 项通过；最终编译后新增 5 项重跑通过。正式工作区/HashRouter 的 IPC 与关闭事件显式替身 16 组交互、16 组主题宽度检查通过，迟到旧入口错误不覆盖新详情。前端直接使用第三方 shadcn/ui 与本地 TypeUI Fundamentals；修复新页错误摘要对比度，已检查文字最低浅色 4.653055/深色 5.804393，按钮至少 44px，无横向溢出，390px 浅深截图已查看。前端构建、Rust 定向格式及差异检查通过；真实 Tauri/完整无障碍、外部 Provider 账号与跨平台未验证，U6/R7 整项不提升，不将回环契约夹具当成外部成功证据。见[请求详情独立路由](验证/2026-10-21-请求详情独立路由.txt)。

I177 请求详情只读合同（2026-10-21，U6/R7）：新增 usage_request_detail，以非空 attempt UUID 为唯一入口；先从当前 SQLite 快照定位 request_id，再读取同逻辑请求仍保留的全部尝试，按 attempt_number、created_at、attempt_id 排序。跨 Provider/模型的重试不能被列表筛选裁掉；同 request_id 的工具、数据源和会话归属不一致时拒绝返回。最多 200 条，超过上限明确失败，不静默截断。入口不存在返回 not_found，不能从日归档重建已删除明细；hasFinalAttempt 只说明存在终态记录，不宣称历史完整。只返回既有 RequestLogView 的脱敏字段，不读取请求/响应正文、凭据或外部文件，不联网、不重试和写数据库。前端独立 /usage/requests/:attemptID，刷新/深链接均只读，响应须核对入口、逻辑请求和逐项归属，切换入口或离页后迟到响应失效；详情提供原列表返回、重读和逐次尝试的 Provider/请求模型/实际模型、Token、费用、计时、状态与脱敏错误，未知值不补零。页面直接使用第三方 shadcn/ui，沿用主题令牌及本地 TypeUI Fundamentals；保留期或来源限制显式展示。

I176 实施结果（2026-10-21）：已按下述合同将固定 OpenRouter GET /key 接入既有额度任务、密钥链引用、SQLite 收据和独立 /providers/quota 页面；新增来源判定与精确额度清单，不新增迁移或依赖。受管字段重复、缺失、超精度、未知预算作用域和无效 UTC 日期明确失败；失败不展示旧额度，提交时核对 Provider、修订和数据源。第三方 shadcn/ui 额度卡区分当前密钥上限、有效预算、零/负剩余、未设置上限、未知重置时间与过期状态，不将密钥预算当作账号充值余额或付费订阅。余额/额度定向 28 项、组件显式 IPC 替身新交互 10 组与旧 DeepSeek 回归 3 组通过；20 组状态/主题/宽度检查无横向溢出，有效按钮至少 44px，已检查启用文字最低对比度 4.653055，390px 浅深截图已查看。前端构建、离线后端检查、Rust 2024 定向格式与差异检查通过。官方规范已保存，SHA256 为 2A5FD8EC4D5B31DD9EBADBC962ED69402E2BD1F539CEAB307AC1313495C4C7EE；生产地址无凭据探测返回 401，仅证明认证拒绝，不能替代真实账号额度成功。真实账号、Tauri/系统密钥链联合链路、完整无障碍和其他平台未验证；不支持管理密钥 /credits、其他订阅来源或未知地址，U7/U8 整项仍未完成。详见[OpenRouter密钥额度与预算重置](验证/2026-10-21-OpenRouter密钥额度与预算重置.txt)。

I176（OpenRouter 当前密钥额度与预算重置，2026-10-21，D05/U7/U8，编码前合同）：已读取并归档官方 https://openrouter.ai/openapi.json，生产server为 https://openrouter.ai/api/v1，GET /key 接收当前Bearer密钥，返回limit/limit_remaining/limit_reset、effective_budget的limit_usd/remaining_usd/spend_usd/reset_interval/resets_at/include_byok。仅对已启用API Key且baseURL精确为https://openrouter.ai或其/api/v1（允许末尾斜线）的Provider开放固定GET https://openrouter.ai/api/v1/key；不查询需要管理密钥的/credits，不读取原生工具凭据、不新增OAuth或管理密钥槽。复用现有余额任务、凭据锁/版本库存复核、15秒/64KiB预算、禁止代理/重定向/重试、确认/取消/中断失败/原ID只读核对。

额度明确标为API Key/预算限额，不冒充账户充值余额或付费订阅。金额从JSON原始数字解码为精确十进制字符串，禁止f64或前端浮点运算；接受有限规范十进制与有界指数，最多32整数位/18小数位，超限明确parse_failed，不截断。原Key limit与剩余成对为null表示未设置上限，不伪造无限余额；当前Key周期usage口径不明时不推导已用，effective_budget使用来源spend_usd。重置周期仅daily/weekly/monthly/null；只有来源明确resets_at的预算才显示UTC时刻，不从周期猜日期。预算字段无效/已知作用域不兼容/日期不合法整次失败；未知元数据、标签、组织/账号/预算ID及原始正文不持久化、不输出日志或前端。零/负剩余额度保留，来源仅额度不能证明账户余额充足，isBalanceSufficient保持null。旧DeepSeek任务/缓存反序列化兼容，新quota增加可选默认空allowanceList；失败清空额度并保留稳定错误，来源/Provider版本不匹配不得提交。官方无凭据探测只能证明HTTP拒绝，不计真实账号成功；真实账号和Tauri缺失须记为未验证。

I175 实施结果（2026-10-21）：持久历史已接可省略 pendingOnly 和SQL状态筛选，前端沿原独立路由提供全部/待处理、筛选空态、迟到响应隔离、分页互斥及错误重试；正式shadcn组件未新增语义化CSS。16项批次和7项共享升级回归通过；官方固定清单完整摘要缓存的真实原生测试1项包含两批次，通过单Codex升级和混合批次子提交后父收据故障→数据库重开→原ID恢复，之后的0.161.0选用不被历史覆盖。六个源文件前后摘要不变；首轮测试未drop旧Database导致重开LockBusy已保留失败并修正测试生命周期，未改变生产锁。浏览器IPC替身9组新交互/18组原回归、16组历史主题宽度检查通过；有效点击区域至少44px、启用文字最低浅4.741667/深6.938930，无横向溢出。构建、后端检查、定向格式与差异检查通过；固定清单/预置缓存不能证明公网latest或完整下载，真实Tauri/跨平台/其他工具仍未验证或未完成，T7不提升。详见[CLI批次待处理与原生执行](验证/2026-10-21-CLI批次待处理与原生执行.txt)。

I175 待处理入口补充合同：cli_batch_list 增加可省略 pendingOnly（默认 false 保持旧调用），true 时在 SQLite 查询内仅筛选 accepted/running/cancel_requested/recovery_required，沿用创建时间/UUID 游标、归属核验和最多50条预算。游标是已登记批次的稳定位置，即使该任务已完成仍可继续其后的待处理记录；不能接受其他任务类型或未知游标。前端历史使用第三方 shadcn/ui 按钮切换全部/待处理，切换清除旧页并隔离旧响应，加载更多保留同一筛选，失败不混入旧筛选或自动执行任务；返回错误过滤结果时明确拒绝。该只读入口不自动恢复、取消或联网。

I175（CLI 批次原生执行与提交中断核验，2026-10-21，T7，实施前合同）：复用 I78 已核实官方固定 0.161.0/0.162.1 Windows x86_64 三件套，只读核对来源完整大小与 SHA-256 后复制到随机隔离程序根；不改现有安装、PATH 或用户配置。审查阶段由测试显式登记固定清单，不冒充生产公网 latest；执行使用正式 CliBatchService、安装器、真实版本进程及 SQLite。验收覆盖单 Codex 全成功、混合批次不支持项保留、子选用已提交而父结果提交失败、原 ID 恢复和终态重放；子成功之后的后续原生选用不得被恢复或历史重放覆盖。故障注入仅限隔离 SQLite 触发器，失败证据和恢复结果分别保存；输入清单、缓存复制不构成公网下载或 Tauri 联用成功证据。不得新增生产网络替身、绕过摘要校验或扩大平台/工具兼容范围；实现与实际结果另记。

I174（CLI 批量升级，2026-10-21，T7，编码前合同）：新增持久批次协调已有受管安装升级任务，不执行前端命令、外部包管理器或未核实渠道。输入 UUID v4、1～3 个不重复的 Claude Code/Codex/Gemini CLI 工具标识；后端生成并固定逐项子任务 UUID、顺序和审查结果。当前只有 I74～I78 核实的 Windows x86_64 受管 Codex 可进入真实升级；其他工具逐项明确 unsupported_version，不能记为成功或据此提升 T7 整项状态。审查先持久登记再后台执行，官方来源、当前选用、目标清单和十分钟确认期沿用原单任务合同；无更新/源失败必须明确，不以假完成代替。用户确认后串行运行已审查项目，一项失败不掩盖其他项；每项原子选用与收据仍由原安装执行器完成，批次不是跨工具原子事务。

批次复用 CLI 全局运行槽/退出准入和规范化安装锁，页面离开不取消后台；取消逐项传播给当前子任务并等待安全结束，不强行中断原子提交，已完成项保留。中断批次启动时只分类恢复，不自动网络请求或升级；原 ID 恢复须明确确认，不重做已完成项。子任务归属于批次，不能从普通安装入口独立启动或取消，普通单任务列表不混入批次子任务。状态/历史仅读 SQLite；损坏归属/顺序/摘要/收据拒绝。界面使用第三方 shadcn/ui 和现有路由，独立 /cli/batches 页面展示工具选择、审查、确认、逐项状态、取消、原 ID 核对/恢复和历史；unknown 响应只核对原任务，不自动换 ID 重发。真实 Tauri/公网批次/系统及多工具适配须分别验收。

I174 补充决议与实施结果（2026-10-21）：无更新结论保存原选用、当前声明版本、官方 latest 和核对时间，网络返回后在同一事务重新核对原选用与发行清单；历史结论不代表当前原生版本。普通安装与通用 task_cancel 均禁止独立取消/执行批次子任务；批次取消在另一个进程持锁时只登记意图，再次核对须重新取得同目标锁并重读当前状态。最终收尾事务处理迟到取消和实际已完成子收据，已完成/无需更新/不支持项不被改写；执行前过期/选用冲突使子审查明确失败，不留可执行孤儿。仅子持久恢复状态允许原批次继续；启动恢复不发网络，不换子ID。/cli/batches 使用现有 shadcn/ui 与本地 TypeUI Fundamentals，初次合法原位登记地址可保留页面实例，替换已有 ID 仍走守卫。

I174 局部验证：15项批次定向、10项安装/7项升级恢复/16项激活发现回归通过，2项依赖真实原生环境的旧测试条件忽略；真实SQLite/后台缺文件安全失败、原ID恢复/取消、运行槽与跨进程锁有证据。正式Workspace/HashRouter的IPC与原生关闭替身交互18组、边界7组、主题宽度24组通过；按钮至少44px，已检查文字最小对比度浅色4.741667/深色6.058875。前端构建通过；完整真实公网批次、Tauri联用、多工具与其他平台、完整无障碍仍未完成或未验证，T7整项不提升。工程最终检查和证据见[CLI批量升级](验证/2026-10-21-CLI批量升级.txt)。

I173 恢复点身份补充（2026-10-21，实施中发现并决议）：Hermes 公开路径标识仍为 hermes/MEMORY.md、hermes/USER.md；共享恢复点计划只接受工具前缀与点分隔标识，不能直接传入上述带斜线标识。恢复点使用 hermes.memory.<规范化完整目标路径的 SHA-256>，同时满足校验并隔离不同 profile 的同名文件。不放宽通用备份校验，不保存绝对源路径到公开标识；密文包内原目标绑定、首次恢复点与每操作回滚恢复点保持既有规则。发现时已有文件保存实际失败，先保留失败输出，再以隔离文件/SQLite/密钥链替身验证修复，不能将旧平台层单文件测试视为完整 Service 发布成功。

I173 补充接口合同（编码前决议，2026-10-21）：新增主窗口只读 hermes_memory_status(operationId: UUID v4)，不接收正文和目标路径，不读取文件或密钥链；仅返回原config_publish/tool/Hermes操作的kind/pathId/beforeHash/afterHash与现有OperationStatusResponse，同一数据库事务验证游标摘要、固定版本、工具归属及状态。新pending保存beforeHash（可为空）；旧任务缺少该字段明确拒绝专用状态核验，仍保留既有工具配置恢复入口。前端仅在已提交原请求待核对时读取；未找到原操作只代表当前数据库未登记，允许重新确认同一冻结请求，编辑内容则使用新ID；已登记的未知/恢复状态禁止自动重发。

I173（Hermes 记忆编辑闭环，2026-10-21，S13/T14，编码前合同）：延续I141固定v0.22.2、当前profile整文件写入及加密恢复点边界，不扩展工具版本/路径。修复缺失文件编辑入口与busy变化引起的隐式重读；一个编辑器持有读取时哈希、草稿和冻结提交请求，保存前用shadcn Dialog明确确认，显示文件类型/路径标识/原哈希/操作ID，不在确认摘要复制正文。保存返回须核对原ID/类型/路径/目标哈希与允许状态，明确成功/失败；响应未知时保留原请求，不自动换ID重发，草稿变化必须使用新ID且先核对原任务。只读读取按连接/显式重读触发，离页成功/失败不污染新页；切换文件、取消编辑和重新读取均经现有草稿保护，提交期间禁用。后端沿用共享ExportSafetyService检查待写正文和原文件，凭据锁保持至发布/提交，安全检查失败不创建pending或明文临时副本；库存/密钥变化在发布前复核，发布后失败保留原恢复依据。测试验证新建、外部变化、确认/取消、重复提交、失联及凭据拒写，不用浏览器IPC替身替代真实CLI/密钥链/Tauri证据。现存恢复状态按原工具恢复入口处理，本轮不能据局部修复宣称S13完整验收。

I171 实施结果（2026-10-21）：新增 SkillUpdateStatusView、主窗口 skill_update_status、Application 校验与 Repository 一致快照查询；原操作 ID、归属、动作、目标修订和请求哈希必须一致，异常结果/重复/未知目标拒绝。新终态保留 action/targetList，旧终态无目标时仅展示原收据；不会猜测修订或授权恢复。启动时将未完成 check 分类为失败，不自动联网；apply 沿原恢复机制与明确确认继续。/skills/updates 独立路由已接真实 API，选择为草稿，首次确认原位登记操作 ID；刷新只读，恢复区改为查看原批次，移除直接执行恢复的旧入口。开始/恢复均展示原目标与副作用并二次确认；响应未知只读，取消与在途更新共用 busy 所有权，迟到响应失效，发布阶段不可强制取消。页面直接使用第三方 shadcn/ui、主题令牌和本地 TypeUI Fundamentals，浅色进度文字对比度已修正，窄屏表格在自身容器滚动。新增状态定向 7 项通过；skill_update_ 回归 13 项（包含新增 7 项）、安装服务 28 项、单安装恢复 13 项及目录发布恢复 1 项通过。浏览器正式工作区/HashRouter 的 IPC/关闭替身 16 组交互、10 组边界、20 组状态/主题/宽度和 4 组确认框检查通过。构建、cargo check、格式及差异检查通过，保留既有警告。未执行完整 Rust 库回归或本轮公网请求；真实 Tauri、桌面 WebView、完整无障碍和跨平台仍未验证，M11 整项不提升。见[Skills 批量更新持久状态与独立路由](验证/2026-10-21-Skills批量更新持久状态与独立路由.txt)。

I171（Skills 批量更新持久状态与独立页面，2026-10-21，M11，编码前合同）：复用既有 skill_update、原检查点/取消/发布/恢复机制，在 /skills/updates 提供目标选择和确认；原任务地址携带 operationId，刷新只读 SQLite，不重发检查、更新或恢复。新增主窗口只读 skill_update_status，仅接受 UUID v4，Repository 在同一数据库快照读取 operation 与白名单游标；必须是 skill_install/app、无 owner_id 且具有合法 check/apply 动作、原请求哈希和不重复目标/结果。新终态保留原动作/目标以便校验与重开，旧终态仅有 result 时允许只读展示且不构造恢复参数；不迁移、不推测目标修订。未完成 apply 的原请求必须通过哈希校验，只有明确确认才可沿原 ID 恢复；check 中断不可恢复，不因查看自动联网。前端轮询/取消/结果必须核对原 ID 和动作、目标与代次；未知动作结果先重读，禁止自动重发。读取失败不保留可执行旧状态；原操作查询与结果展示不依赖当前 Skills 分页或后续名称/修订变化。开始或恢复前展示具体目标与副作用并确认，原子发布阶段不可强行取消。页面直接使用第三方 shadcn/ui 和主题令牌，离页/关闭继续沿用全局 busy/草稿守卫，不引入前端文件、网络或数据库操作。不扩展 GitHub 来源、工具原生同步或备份安全边界；实现及验证另记。

I170（CLI 版本任务独立路由与原任务校验，2026-10-21，T7/T8，编码前合同）：既有 /cli 保留来源审查、任务分页和版本发现，将单任务状态、开始/恢复/取消确认移至 /cli/tasks/:operationID。审查返回有效归属后才进入任务地址；刷新或直接打开只调用 cli_managed_install_status，不重新审查、下载、开始或恢复。只接受 UUID v4，返回 operationId 必须与地址一致且 operationKind/ownerKind/intent/修订/发行清单属于已知版本任务，无法读取或归属不符时不显示旧详情且不允许执行。所有轮询、刷新和动作响应绑定原地址与代次，切换/卸载后的结果失效。开始/恢复/取消继续使用原命令、原 ID 和明确确认；结果未知先重读原任务，不自动重试写入。运行任务仍独立于页面生存，不因离页取消；登记动作期间沿用全局 busy 导航/关闭守卫。审查到期使用实时计时显示并禁用开始，原恢复不受首次审查到期误拦。界面直接复用第三方 shadcn/ui 与主题令牌，不改变已核实的 Windows Codex 来源/版本/后台生命周期或扩展安装渠道。任务列表读取失败不得显示为空成功；分页保留现有原游标逻辑。本轮实现与验证另记。

I170 实施结果（2026-10-21）：CLI 列表与单任务页已拆为独立路由，审查后进入原任务地址；页面刷新、深链接和列表重开仅重读原状态。共用校验覆盖 UUID v4、CLI/app 归属、已知状态和意图、安全整数修订/进度/有效期、稳定版本、三件套顺序/大小/SHA256、完成收据及同 ID 冻结计划。轮询、手动刷新和动作响应均有原地址/代次约束；读取失败清除可执行详情并停止自动轮询，显式重读成功才恢复。开始/恢复/取消沿用原 API、ID、修订和确认；动作结果未知只重读状态，离页不取消后台。审查实时到期同时禁用主按钮和已打开的确认框，正常轮询不使确认失效。界面直接使用第三方 shadcn/ui，遵循本地 TypeUI Fundamentals，详情错误提示按主题令牌修正对比度。正式工作区/HashRouter 的 IPC 与关闭事件替身检查 15 组、边界 10 组、确认弹窗 6 组通过；5 状态×2 主题×2 宽度共 20 组布局与已检查启用文字对比度通过，按钮至少 44 px。npm run build 通过，主 chunk 保留既有体积警告；差异检查通过。本轮仅改前端，未重编译或测试 Rust；真实 Tauri/原生关闭、官方网络与 Windows 原生安装联用、完整无障碍和 macOS/Linux 未验证。批量升级、其他工具和平台安装未因本增量开放，T7/T8 整项不提升。见[CLI 版本任务独立路由](验证/2026-10-21-CLI版本任务独立路由.txt)。

I169（skills.sh 候选来源审查与安装衔接，2026-10-21，M9/M10）：本轮只读核实 vercel-labs/skills 官方 docs/commands.md 的 owner/repo、GitHub URL 和按名称选择 Skill 格式，并实测 skills.sh/api/search 的 id=source/skillId、source=owner/repo；证据归档 .playwright-mcp/skill-source-compatibility.json。目录索引的 Skill 名称或 slug 不能推定仓库内路径。新增独立 /skills/install/source?candidateId=owner/repo/skill 页面；用户确认检查后，主窗口命令仅接收 UUID v4 与受限候选 ID，从固定 api.github.com 读取仓库元数据，核对正数仓库 ID、owner/repo、规范 HTTPS 地址、公开且非 disabled 状态及有效默认分支，再读取该分支完整目录树。重命名跳转、私有、归属不符、非法或不存在仓库均失败，不尝试认证或其他来源。

复用 I168 的活动租约、原 ID 取消、四活动上限、30 秒总预算、8 MiB 响应/100000 条目/256 安全候选、严格 JSON、无代理/重定向/隐式重试规则；元数据与树在同一预算和取消范围内，只返回白名单，不写库/文件、不下载正文、不执行工具。返回原候选/操作 ID、已核实仓库/默认分支/树 SHA 与目录。独立页显式展示原候选、GitHub 来源和快照；用户选择实际目录后才能进入现有 GitHub 安装确认页，传递树 SHA 与目录，之后由原安装入口完整校验和发布，不运行 npx 或安装外部 CLI。不得以 slug 猜目录或自动安装名称相似项。目录候选为空、归属错误和检查失败不得显示成功；原 ID 取消未确认继续等待，来源变化/离页取消并失效迟到响应；选择为草稿，离开保留既有守卫。该合同不开放私有仓库、GitLab、任意 Git/ZIP URL、认证或 skills.sh 直接下载；后续更新仍沿 GitHub 仓库分支。实现与联合验证另记。

I169 实施结果（2026-10-21）：来源请求/返回类型、主窗口 `skill_source_resolve`、共享取消租约及 `/skills/install/source` 独立页面已接通。skills.sh 搜索候选先核实 GitHub 元数据和默认分支，再列出实际目录；不按 slug 猜路径，不自动选择。明确选择后进入既有 GitHub 确认页，携带仓库、分支、目录和固定树 SHA，沿用安装收据、幂等和恢复机制。前端直接使用第三方 shadcn/ui，遵循本地 TypeUI Fundamentals；来源页错误提示按主题令牌调整文字对比度。最终服务定向 28 项、搜索 5 项、恢复 13 项、ZIP 14 项通过；3 个公网条件项默认忽略，其中新增搜索→来源审查→生产安装联合项已显式执行通过：anthropics/skills/brand-guidelines 在树 dbd4588f9e1033efb41dad4bef2f7947c8993d44 的 skills/brand-guidelines 目录安装 2 个文件，SQLite 重开和原 ID 重放通过。组件 API 替身 13 组、正式工作区/HashRouter 的 IPC 与关闭事件替身 7 组交互通过；12 组状态/主题/宽度检查通过，按钮至少 44 px，已检查启用文字对比度不低于 4.74。构建、cargo check、格式及差异检查通过。真实 Tauri/原生关闭、完整无障碍和 macOS/Linux 未验证；skills.sh 其他来源未开放，M9/M10 整项不提升。见[Skills 来源审查与安装衔接](验证/2026-10-21-Skills来源审查与安装衔接.txt)。

I168（GitHub Skill 目录发现与快照确认，2026-10-21，M9/M10）：独立 GitHub 安装页复用既有 Git Trees/Blobs 管线，新增主窗口只读目录发现与原 ID 取消；请求仅 UUID v4、既有受限 HTTPS 仓库和分支，不接受网络根地址或执行参数。目录发现仅请求固定 api.github.com 递归树，不下载文件、不写库/目录、不执行 Skill。最多四个活动发现，30 秒总预算、8 MiB 树响应及 100000 个条目，严格 JSON、不完整树拒绝，最多 256 个安全普通 SKILL.md 路径；超过边界整批拒绝，不截断后宣称完整。返回仓库/分支/树 SHA 和排序目录；发现不代表正文或依赖已验证，真正安装仍复核全部所选清单与内容。代理、重定向和 HTTP 自动重试关闭。

安装新增可选 expectedTreeSha（40 位小写十六进制）；为空时旧请求序列化与哈希保持原样。经发现选择的安装以该不可变树 SHA 请求并核对返回 SHA，分支仍作为后续更新来源保存，不因确认后分支漂移下载新对象。页面显示树 SHA、目录候选与检查/取消入口，选择后可再编辑目录并保留原草稿守卫；已检查时只允许候选列表中的目录提交，包括空串表示的仓库根目录，表单提交也必须核对。编辑目录不会自动下载，原任务地址记录 SHA 后刷新仅查询原操作，不重发安装；安装回执核对树 SHA 和所选目录，显式根目录也参与核对。切换来源/离页取消发现并失效迟到响应，检查失败不产生成功或空目录结论。既有手填目录及无 SHA 历史安装地址继续兼容；skills.sh 来源解析不因本增量开放。

I168 实施结果（2026-10-21）：Domain、Application Service、主窗口命令、类型 API 和既有 GitHub 独立路由均已接通，无新增依赖或数据表。发现与安装共用严格目录树读取；安装保留原文件暂存、原子目录发布、收据及恢复管线。最终产物服务定向 24 项通过、2 公网条件项默认忽略，恢复 13 项通过、1 子进程辅助项忽略，ZIP 14 项通过。显式执行两项公网检查均通过：生产只读客户端在 anthropics/skills main 取得树 dbd4588f9e1033efb41dad4bef2f7947c8993d44，发现 20 个目录；生产安装服务在隔离目录安装 skills/brand-guidelines 的 2 个文件，完成原子发布、扫描哈希、SQLite 重开、原 ID 重放和错配 SHA 拒绝，未执行 Skill。浏览器组件 API 替身 14 组交互、三状态/两主题/两宽度 12 组视觉检查通过；cargo check、前端构建、格式和差异检查通过。真实 Tauri 联用、桌面无障碍及 macOS/Linux 尚未验证，skills.sh 安装仍未完成，M9/M10 整项不提升。详见[GitHub Skill 目录发现与快照安装](验证/2026-10-21-GitHubSkill目录发现与快照安装.txt)。

I167（CLI 逐工具与候选更新检查，2026-10-21，T6/T8）：复用只读 `cli_check_latest` 的既有 CliQuery，前端开放逐工具及重复安装候选的检查入口，不接受 URL、文件路径或执行参数。重复安装默认仍不比较；仅当请求显式携带 candidatePathId、重新发现的实际 installPathId 与之精确相等且候选列表仍包含该 ID 时，才比较该入口本次实际版本与固定 npm latest。此比较不选择或删除安装，不改变受管核实失败、未知/预发布版本和远端失败的原有优先级。单工具结果只替换该工具，其他条目保留；本机发现数据更新或离页使在途请求失效并按原 ID 请求取消，迟到结果/错误不得覆盖新数据。沿用 I69 的预算、单租约、取消、来源与安全边界；不据此开放批量升级或其他安装渠道。实现与验证另记。

I166（余额任务重新进入与收据失败，2026-10-20，U7）：新增主窗口只读 `quota_refresh_latest(providerId)`，返回该 Provider 最近的 `QuotaRefreshView` 或 null；优先返回仍活动的余额任务，否则按 SQLite 登记顺序返回最近记录，不联网、不改变任务状态，也不以旧 Provider 版本的历史结果替代当前余额缓存。页面显示最近任务、明确状态和“继续查看查询/查看最近查询”入口；有活动任务时禁止创建新刷新，进入原操作后保留现有归属核验、轮询和取消。未成功读取最近任务时停止新增提交并允许重新读取。后端单 Provider 活动检查独立于最近记录排序，避免时钟回拨使旧终态遮住活动任务；余额缓存同样按登记顺序选择。

后台查询结束后，若结果提交或回读失败，先重读原操作的持久状态；已终态只返回原结果，不覆盖，仍 running/cancel_requested 时最多补记一次 DatabaseCommitFailed 失败终态，取消与版本冲突继续优先。该补记不重发 HTTP，也不保存未能提交的余额。补记或状态读取也失败时保留原持久记录，仍由启动中断分类处理，不按时间推断任务已经停止。实现与验证另记。

I165（DeepSeek 余额数据源与刷新合同，2026-10-20，D05/U7/U8）：已读取官方 `https://api-docs.deepseek.com/api/get-user-balance/` 和首页认证示例，核实固定 `GET https://api.deepseek.com/user/balance`、Bearer API Key、`is_available` 及 `balance_infos` 的 CNY/USD 和三种十进制字符串余额；无凭据实测固定端点返回 401。仅当启用 Provider 使用 api_key 且 base_url 精确为 `https://api.deepseek.com`、根路径或 `/v1`（可有尾斜杠）、无查询串/片段/凭据、默认 HTTPS 端口时开放；不通过 Provider 名称猜测来源，不给镜像或自定义地址转发凭据。协议类别不改变这个独立账户余额接口的归属。其他来源保持 unknown。

`quota_get(providerId)` 只读 SQLite 中最近的匹配 Provider revision/凭据引用摘要的余额结果，不自动请求网络。新增主窗口 `quota_refresh(QuotaRefreshRequest { operationId, providerId, expectedRevision, confirm })`、`quota_refresh_status(operationId)`；独立 `/providers/quota?providerId=...&operationId=...` 显示来源、刷新/认证/失败/过期状态与可取消阶段。每 Provider 最多一个活动刷新、全局最多四个；同 Provider 最少间隔 60 秒，五分钟后结果标为过期，失败不继续展示旧余额为当前成功。所有被接受的刷新登记 operations(quota/provider)，只保存参数摘要、稳定错误和白名单结果；同操作 ID 不重新请求，启动仅将中断请求分类失败/取消，不自动联网。总预算 15 秒、响应上限 64 KiB、只接受 JSON 200，401/403、缺少默认 API Key 引用或密钥链中已无该秘密时为 authentication_required，操作记为 failed；密钥链访问故障及其他非成功/超时/格式失败为 unavailable，空余额列表为 unknown；不将未知、失败或未查询转成零。返回值保留每币种总额/赠送/充值十进制原串，不进行浮点运算或跨币种相加；重复币种、未知币种、重复 JSON 键、非十进制金额拒绝。金额最多 32 位整数和 18 位小数，可有负号，不接受指数、加号、空白或数值型字段。

API Key 仅在 Platform 密钥链中读取，使用既有公网 DNS 校验与固定连接的 Provider HTTP 客户端，禁用环境代理、重定向和隐式重试，认证头标记敏感，不保存/返回响应原文或任意错误正文。发送前和结果提交事务复核 Provider revision、凭据 pending 与引用摘要；变更/取消优先，不提交为有效余额。源接口不提供订阅或重置时间，resetAt 保持 null，明确不推断重置周期；这只开放 DeepSeek 账户余额子范围，不提升其他订阅来源或 U7/U8 整项验收。实现与真实账号/跨平台验证另记。

I164（远端归档清理并发与收据边界，2026-10-20）：I163 只授权原发布计划中未尝试写入索引的孤立快照。清理登记事务复核同步目标 revision，并与目标编辑、删除、凭据变更及其他远端任务共用目标占用裁决；同一归档的本地和远端清理互斥，避免一方提升来源 revision 使另一方无法提交收据。GET 必须同时匹配原强 ETag、归档大小及 SHA-256，ETag 不能替代内容哈希。删除前取消不发送 DELETE；登记删除意图后禁止强制取消。DELETE 结果未知或成功后收据提交失败时保留原操作与目标占用并进入 recovery_required，显式恢复先条件 GET；404 仅补记 already_absent，不再 DELETE。终态授权重放只读取历史，已标远端移除的来源不得用新 ID 再次清理。该合同不授权索引删除、删除传播、任意对象清理或自动联网恢复；实现和验证状态另记。

I136：按 §12.3 先行合同复用ZIP兼容范围和恢复管线，新增路由不扩大原生版本/平台支持。仅首次原位REPLACE登记双UUID v4且其他查询不变可绕过草稿守卫；已固定任务不可用该入口替换身份。查询/取消都核对operationKind、ownerKind及ownerId；取消前再次读取可取消状态，后端仍负责最终原子边界裁决。刷新不恢复文件正文，查询失败等待显式重读，结果未知不自动安装。实际证据见 [Skill ZIP 安装独立路由](验证/2026-10-19-SkillZIP安装独立路由.txt)。

I135：按 §12.3 明确绑定新增/编辑的存在性边界；可选字段 None 不编码以保持历史收据，显式意图与 revision 在事务内共同核对。原路径身份保持，普通数据库绑定保存不扩展原生工具路径、版本或平台范围；旧调用者缺省 upsert 行为保留，不能将新编辑页的检查宣称覆盖所有历史调用。结果见 [Skills 绑定独立编辑路由](验证/2026-10-19-Skills绑定独立编辑路由.txt)。

I134：按 §12.2 既有“普通编辑仅更新正文”约定，明确前文读取外部文件/原子替换步骤对应工具文件发布；普通数据库保存与原生同步分别反馈。独立编辑复用现有精确get、CAS和凭据检查，不引入新工具/路径/原生写入兼容范围。真实桌面和其他环境待验，见 [Prompt 编辑独立路由](验证/2026-10-19-Prompt编辑独立路由.txt)。

I133：普通 MCP 保存/JSON 导入复用 §12.1 的通用凭据检查与事务门禁，子集快照事务入口传入同一检查器；不新增外部工具兼容范围，不改变 D07/D12 的跨设备恢复待决边界。历史明文污染不会自动清除，未知自由文本秘密不能仅凭语法检查判为安全；完整验收状态另见 [MCP 写入凭据检查](验证/2026-10-19-MCP写入凭据检查.txt)。

I128：按 §7.4 补齐 Provider 分类/连接变化与凭据代际提交的事务失效，普通保存、四类快照、完整便携导入共用完整状态/时间/来源清除规则；旧版本已提交引用的清理恢复也补偿失效。12 项新增隔离测试及受影响回归 181 通过/1 条件跳过/0 失败，证明 CAS、模型写入、凭据 SQL、外层提交失败回滚，以及运行时队列/固定别名排除和重开恢复。没有前端、依赖或迁移变化，未运行本轮全量套件、真实系统密钥链、账号/Tauri或跨平台；生产资格授予与原生接管入口仍未完成。P1/P5/R4/R11 整项状态不提升，见 [Provider 核验失效](验证/2026-10-19-Provider核验失效.txt)。

I127：项目新增/编辑独立路由、按 ID 读取、原请求重试与草稿/提交边界按 §12.4 实施，不引入新的外部兼容范围。27 项真实 SQLite 后端检查、前端构建、28 项浏览器替身交互与12组布局通过；数据库重开后按ID读取最新快照及旧版本拒写已有证据。真实Tauri/窗口事件、跨平台、项目原生发布和跨设备关联仍未完成或未验证，P13/M16 整项仍未完成。见 [项目编辑独立路由](验证/2026-10-19-项目编辑独立路由.txt)。

I126：Codex 0.162.1 的兼容用户 Skills 路径、显式名称正文加载、用户名称/文档路径禁用和后续匹配覆盖规则已按 §12.3 定约。Windows 共享 .agents/skills 由 Win32 Known Folder 决定，不能以 USERPROFILE 重定向；生产启用与发布前检查该目录，复杂格式保守拒绝。实现复用 I124/I125 双密文 bundle 与原 ID 状态机，真实 CLI/系统密钥链联合链、SQL 故障后固化正文恢复、Claude/Gemini 原生回归及完整 Rust 回归通过；该结果不扩大项目/系统策略、完整原生路径选择器、命名空间/插件、其他版本/平台和默认/项目目标。跨设备原生恢复仍未完成，Gemini Node24退出问题未修复。见 [Codex 原生 Skills 同步](验证/2026-10-19-Codex原生Skills同步.txt)，M12/P8/T14 整项仍未完成。

I125：Gemini Skills 的用户目录、别名/项目优先级、原生禁用、固定格式与实际工具恢复点身份已按 §12.3 定约并实现；Node 22 的原生 activate_skill/正式恢复/系统密钥链联合链、Claude 原生回归和完整 Rust 回归通过。Node 24 激活后退出触发 libuv 断言仍未解决，不能计为兼容通过；系统/管理员/项目策略组合及其他工具/版本/平台、默认与项目写入保持待核实。见 [Gemini 原生 Skills 同步](验证/2026-10-19-Gemini原生Skills同步.txt)，M12/P8/T14 整项仍未完成。

I124 的 Skills 原生格式、文件归属、密文 bundle、准备取消、单文件发布、部分发布/SQL 失败恢复、跨进程锁及外写竞态已在 §12.3 先行定约；本次只开放该固定子范围。实施结果：正式服务、真实 Claude CLI 与系统密钥链联合链和全部新增测试已通过；完整回归 1039 通过、31 条件跳过、0 失败，独立路由 13 项交互和 4 组布局通过。见 [Skills 原生同步](验证/2026-10-19-Skills原生同步.txt)。尚未核实的其他工具/版本/平台、默认和项目目标、非 ASCII 文件名、其他 YAML frontmatter、文件/目录形状转换及跨设备原生恢复仍保持关闭，不以本次交付替代 D03 全范围验收。

I123 的 Codex MCP 固定子集、TOML 编辑边界、同文件首写点及开放条件见 §12.1；实施期间不扩大已核实版本/平台，未验证的原生权限和模型工具调用另列证据，不以配置命令成功代替连接验收。

下表为外部事实和发布证据登记。第 22 章已经固定通用代码的默认行为；表中“待明确”只表示尚未取得对应工具、平台、服务或依赖的证据，不阻塞通用模块、状态机、错误处理和安全默认值的编码。未取得证据的能力必须保持 `unverified` 或 `unsupported`，不得打开写入路径。每项形成决议时记录结论、依据、版本／核实状态和受影响章节，再将状态改为已明确；实现和验证状态另行记录，不能混同。

#### 实施前置门禁

阶段 0 完成前允许实现通用类型、数据库迁移、只读发现和错误状态，但不得接通任何会改变外部文件或产生上游副作用的路径。以下决议未完成时，相关能力只能执行安全探测、展示原始差异或返回稳定的不支持错误：

- D03：工具版本、路径、受管字段和资源格式未核实，适配器不得写入。
- D04：协议请求、响应、流式事件或降级边界未核实，路由不得转发或静默丢弃字段。
- D07：备份加密、密钥封装或恢复口令协议未核实，含凭据文件不得覆盖。
- D08：路由归属、来源和认证边界未核实，路由只允许关闭或返回 `route_unauthorized`。
- D09：目标锁、符号链接和条件发布能力未核实，所有外部配置写入保持关闭。
- D10：非幂等和结果未知的重试边界未核实，禁止自动重试并返回稳定错误。
- D16：凭据类型、路由资格或刷新补偿未核实，禁止路由、聚合和凭据投影。

门禁解除必须同时提交决议记录、契约版本、固定夹具、失败测试和需求追踪更新；只完成文档阅读或 UI 占位不算解除门禁。

I122 的 Gemini MCP 合同见 §12.1；只扩展精确 Windows/0.64.0/显式目录既有 settings.json，固定原生字段子集、与认证共用的首写恢复点及按工具状态归属按该节执行。原生 list 的 Node libuv 退出失败不算验证通过，正常会话发现与生产联合链分别留证，不扩大主 agent 的工具权限。实施与验证见 [Gemini 原生 MCP 同步](验证/2026-10-19-Gemini原生MCP同步.txt)，整项仍未完成。

I121 的 Hermes 记忆安全查看合同见 §12.2；仅加强既有只读输出和独立路由，不放开 D03/D07/D09 的生产写入门禁。实施与验证见 §12.2 及 [Hermes 记忆安全查看](验证/2026-10-19-Hermes记忆安全查看.txt)，S13 整项不提升。

I120 的 Gemini 用户 Prompt 合同见 §12.2；固定 Windows/0.64.0/显式目录既有 .gemini/GEMINI.md，精确版本保留默认文件名并分层合并，完整文件预算与工具归属按该节执行。原生/系统密钥链及浏览器证据见 [Gemini 原生 Prompt 管理](验证/2026-10-19-Gemini原生Prompt管理.txt)，不推断其他版本或项目目标。

I119 的 Codex 用户 Prompt 合同见 §12.2；只扩展已明确的 Windows/0.162.1/显式目录既有 AGENTS.md 子范围，override 文件存在即关闭；实施和原生联合结果见 §12.2 及 [Codex 原生 Prompt 管理](验证/2026-10-19-Codex原生Prompt管理.txt)，不将官方页面 403 当作已读取证据。

I118 的初次全文接管合同在 §12.2 冻结，责任人为 Agent Dock 开发，影响 D03/D07/D09、M8/M15/P8/T14：仅复用已核实的 Windows Claude Code 2.1.220、显式绝对目录及既有 CLAUDE.md，不扩大工具或路径门禁。确认后整份原文迁入一个受管资源；任何原文字节外改拒绝，不能用区外重算覆盖。pending 不保存正文，发布后同事务创建资源/绑定/来源/快照/归属，失败按原 ID 回滚。专用状态查询核对初始导入证明、工具/文件归属及终态配置收据；成功删除 pending 文件行后不伪造文件观察状态，活动操作只返回固定目标标识。实现和验证结果另见 §12.2 及 [Prompt 原生初始导入](验证/2026-10-19-Prompt原生初始导入.txt)，不宣称阶段 0 或整项通过。

I114 在同一已核实文件范围增加按工具批量发布；目标状态、联合绑定/快照提交、批次归属与原 ID 回滚规则及验证结果见 §12.1，不扩大工具/路径门禁。

I113 的 D03/D09/D16 子范围已在 §12.1 冻结：仅 Windows / Claude Code 2.1.220 / 显式覆盖目录的已存在用户 MCP 文件；稳定 UUID 节点、非敏感归属收据、旧引用重建、加密恢复点及原 ID 回滚规则见该节。凭据轮换先移除节点；默认/新建/多工具批量及跨平台仍待实施，不将本次子范围作为 D03 或阶段 0 全部通过。

I355 / D01 WebView 存储决议（2026-10-28，责任人 Agent Dock 开发，影响 T1/T5、§4）：本地 Tauri 2.12.3 / tauri-utils 2.10.1 / Wry 0.57.0 源码确认，Windows/Linux 缺省会选择系统应用目录；WindowConfig 的相对路径不能替代固定绝对路径；macOS WKWebView 不支持 data_directory，dataStoreIdentifier 也不定义程序旁目录。Windows 按 §4 的显式 builder 路径和无 WebView 原生错误入口实施，已有本机真实调试证据。I356 已完成包含新代码的 Windows release/便携产物复核；Linux 原生错误入口、macOS 满足固定目录的可行 API/发布形式及 WebView2 企业策略仍待核实；不以系统目录、私密模式或测试环境覆盖作为决议替代。详见 [I355 验证](<验证/2026-10-28-Windows WebView固定目录与启动失败提示.txt>)。

| 编号 | 决议必须包含的内容 | 影响范围 | 责任人 | 状态 |
| --- | --- | --- | --- | --- |
| D01 | 三平台发布产物、安装与便携形式、运行依赖、签名及程序目录定义 | 数据目录、打包、T1、T5 | Agent Dock 开发 | I355/I356 Windows 固定 WebView 目录及新 release/便携包局部核实；I358 Linux 固定缓存/原生错误已编码，平台编译与运行未验证；macOS 方案及企业策略仍待核实 |
| D02 | Provider 预设服务清单、种子版本与更新来源、用户编辑字段识别规则 | P1、P2、预设更新 | Agent Dock 开发 | I359 实现来源、预览/CAS/幂等更新及导入保护；I360 按官方公开文档核实 DeepSeek 种子 1 模型目录，保留种子 0 历史收据基线；其他目录和真实上游兼容性仍待核实 |
| D03 | 各工具版本、配置路径及受管字段；MCP／Prompt／Skills／会话／账号能力矩阵；资源归属、格式变体、增量扫描窗口与消息语义；会话支持集合和聚合目录更新规则 | 全部工具适配、需求第 3.1 节、P11、A、M、S | 待指派 | 基线已定，证据待核实 |
| D04 | 四种协议的参数、错误、普通响应与流式事件、交错工具调用、图片、Thinking、降级边界及超时事件；模型目录和别名兼容 | P4、R2、R6、R8、A、§11 | 待指派 | 基线已定，证据仍按子范围核实；I361 的 Responses 无状态转换及 I362 的 Messages 同协议原生入站合同见§11.3；本机证据分别见[Responses 入站路由](验证/2026-10-28-Responses入站跨协议路由.txt)、[Messages 原生入站](验证/2026-10-28-Messages原生入站路由.txt)。I365 的 Messages→Gemini JSON 限定合同及官方 UsageMetadata 证据见§11.3；缺失缓存、签名/思考、top_p、关闭并行或流式均拒绝，缓存创建/费用未知；不解除真实 Provider/SDK/CLI 资格。Messages 跨协议流式的初始计量/签名/停止序列无损规则仍待定义；I363 已登记 Messages→Chat 非流式 JSON 子范围及拒绝边界；回环已验证，真实上游待验证，流式/签名 thinking/stop_sequence 无损规则仍未定义。 I366 修复 Gemini 通用请求 top_p→topP 并拒绝未知顶层参数，合同见§11.3；Google 当日 GenerationConfig 对新模型忽略采样的说明已登记，字段证据不代表模型资格；Messages/Responses top_p 及跨协议流式门禁保持。  I367 Gemini Native 原生 JSON 入站合同与结构化输出歧义边界见§11.3/§13.3；本机协议/HTTP验证，不开放正式工具资格、原生SSE或跨协议。 I368 的原生 SSE 限定合同见§11.3/§13.3，本机105项相关回归通过，仅替代原生SSE未完成子范围；正式工具每契约仅单一后缀，JSON/SSE配对方法的契约扩展与联合验证继续待核实。真实账号/SDK/CLI与跨协议资格不变。 |
| D05 | 余额、订阅额度和重置时间的数据源、认证、刷新频率、未知值及失败语义 | U7、U8 | 待指派 | DeepSeek 账户余额合同见 I165；真实账号及其他余额/订阅来源仍待核实 |
| D06 | 项目快照及资源跨设备范围、设备路径和凭据引用重关联；云盘整目录的异机恢复边界 | P13、T3～T5 | 待指派 | 基线已定，证据待核实 |
| D07 | 含凭据备份的确切 AEAD／KDF 算法及参数、操作系统主密钥封装、恢复口令格式与强度提示、跨设备解封 UI、密钥轮换和旧索引迁移；v1 保留每类 20 个／30 天、总空间上限 2 GiB 或可用空间 10%（取小）；不得改变第 5、6 章的失败关闭基线 | P8、T13、全部敏感文件改写 | 待指派 | 加密和保留默认值已冻结，平台密钥链证据待核实 |
| D08 | 回环入口路径与工具归属、来源／认证边界、大小限制及错误；共享服务下歧义或未知请求处理 | R1、R3、R7、R9、§11.4 | 待指派 | 基线已定，证据待核实 |
| D09 | 规范化目标锁在 Windows／macOS／Linux 的具体 API 与共享卷能力、符号链接和路径别名判定、新建／替换发布 API 与 ACL 细节及目标工具非协作写入的可接受边界；第 9 章定义的串行发布与冲突关闭为基线 | T14、§8～9、MCP／Prompt／Skills 发布 | 待指派 | 基线已定，证据待核实 |
| D10 | 非幂等和结果未知的重试规则、候选耗尽、等待／退避、Retry-After、各层超时计时与失败计数 | R5、R6、§11.5～11.6 | 待指派 | 基线已定，证据待核实 |
| D11 | 强制退出的二次提示内容、可恢复入口和各平台窗口关闭／退出拦截行为；正常退出／用户停止恢复失败时默认阻止关闭并保持路由运行 | R10、路由停止、§9.6、§19 | 待指派 | 基线已定，证据待核实 |
| D12 | 各类导入导出和同步快照的格式版本、资源清单、校验、重复对象、冲突、删除传播、部分失败与重试；备份触发、保留、清理与恢复范围 | P5、M5、U10、T3、T4、T13、T19 | 待指派 | 基线已定，证据待核实 |
| D13 | 各 CLI 支持渠道、版本比较、权限、执行环境、升级失败与重复安装；WSL 发行版、路径转换和进程归属 | T6～T9、S8 | 待指派 | 基线已定，证据待核实 |
| D14 | 会话批量删除的原始文件、缓存、索引范围，重扫行为、部分失败及历史用量保留提示 | S9 | 待指派 | 索引/消息删除、源文件游标重置及 request_logs/去重映射保留已实现；原始文件与缓存删除、统计删除范围及部分失败恢复策略仍待决 |
| D15 | 缓存命中率、输出速率的公式与有效样本，性能环境、计时范围和统计口径；v1 日边界固定 UTC，未来本地日边界必须基于原始明细重聚合 | U2～U5、S10、§18 | 待指派 | 公式和 UTC 基线已冻结，未来时区需求仍需产品决议 |
| D16 | Provider 认证类型、主凭据与路由资格；MCP／同步凭据引用、Header 槽位、OAuth 刷新并发、更新与删除补偿 | P12、R11、MCP、§6～7 | 待指派 | 基线已定，证据待核实 |
| D17 | 日志队列容量、背压、持久化确认、故障与异常退出的记录缺口，以及页面完整性提示 | R7、U6、用量恢复与统计 | 开发实施 | 按 §5.2 和 §11.4 执行；日志缺口状态通过生产契约、桌面交互和完整窗口退出恢复测试确认 |
| I08 | models.dev 的 tiers、context_over_200k、reasoning、input_audio/output_audio 无法由现有四单价表完整表示；须明确复杂计价的领域模型、迁移及协议用量归一化 | D12、§5.3.4、§13.3、U9、U10 | 开发实施 | 固定四类价格的下载、预览、保护和导入规则按 §5.3.4 和 §20.2 执行；复杂计价条目拒绝导入并标记不支持，U10 不因四类价格导入而宣称完成 |
| I09 | 故障转移成员缺少整队 CAS；策略首次保存 revision=0 与不存在状态相同；failover 的 is_default 不应抢占排序 | R4、§5.3.9～10、§11.5 | 开发实施 | 规则见 §5.3.9～10 和 §11.5：队列与策略共用工具 revision，首次持久化为 1；按数组顺序选择，聚合成员隔离；外部协议和认证证据仍受 D04/D16 门禁约束 |
| I10 | half_open_max_probes 原校验允许 1～100，与 §11.6 明确最多一个探测冲突；旧请求结果可污染重置后的状态 | R6、§5.3.12、§11.6 | 开发实施 | 以 §11.6 独占探测为共同约束，前后端只接受 1，不扩大并发；`0002_add_circuit_probe_generation.sql` 迁移增加 `circuit_epoch` 和 `probe_token`。精确状态转移与中断规则见 §11.6，外部协议失败分类仍需 D04/D10 证据 |
| I11 | 多尝试后在退避/准备中取消时，单次 is_success 无法同时表达尝试事实和逻辑终态；跨 Provider 的幂等键不能证明失败请求未在上一服务执行 | R5、R7、U2～U6、§11.5、§13.3 | 开发实施 | 发送前连接失败的重试规则见 §5.3.14 和 §13.3；`0003_add_request_outcome_and_attempt_phase.sql` 迁移增加独立逻辑终态与尝试序号，不改原尝试结果。429/5xx 跨 Provider 可重放的上游资格与证据仍待核实，不仅凭 Header 名或状态码打开重试 |
| I12 | 请求日志插入失败会回滚同事务内健康计数，导致故障 Provider 继续被选中；不能为修复健康伪造请求明细 | R6、R7、U6、§11.6 | 开发实施 | §11.6 和 §5.2 规定日志故障后的健康快照修复，不重放上游或计费；D17 队列按 §5.2 和 §11.4 执行，内存熔断按 §11.6 执行 |
| I13 | 日志异步批量写入后，入队不代表持久化；重试、半开租约、逻辑终态和正常停止必须等待明确提交，进程内失败计数也不能证明重启后的统计完整 | D17、R6、R7、U6、§5.2、11.6 | 开发实施 | §5.2 和 §11.4 规定队列、确认、故障及跨重启缺口；退出流程按 §22.10 等待明确提交，不解除生产工具门禁或完整退出恢复要求 |
| I14 | 原低层写入器使用覆盖式新建，且通用错误清理无法区分替换前失败与替换成功后的读回失败；没有可供 pending 预登记和重建的独立准备阶段 | D09、P8、T14、§9、22.8 | 开发实施 | 按 §22.8 固定分阶段计划、私有临时权限、不覆盖式新建和逐次调用发布分类；跨平台隔离文件测试按第 17 章执行。pending、目标锁、加密恢复和跨平台验证全部满足前不开放工具写入 |
| I15 | §22.8 将目标锁固定在各自 config/locks，但 §9.5 同时要求不同便携程序副本指向同一工具文件时取得同一目标锁；仅同名摘要、不同物理锁文件不能实现这一要求 | D09、T14、§9.5、22.8、I34 | Windows 本机固定磁盘公共锁域已决议并实现；其他平台待完成 | Windows 通过 I34 命名内核对象补齐各程序副本的共同身份，保留 config 锁文件；私有 DACL、目标替换、失败释放和真实子进程竞争/退出已有验证。Unix 仍只有本 config 锁域，网络卷/其他别名组合不开放。D03/D07/D09 整体门禁未解除，详见[Windows 跨副本目标锁](验证/2026-10-17-Windows跨副本目标锁.txt)。 |
| I16 | 加密原型没有完整标识/KDF 参数、未使用排序 CBOR，也未校验解密后的源哈希；密钥链模式及备份文件与 pending/索引的协调未实现 | D07、P8、T13、§22.9 | 开发实施 | 按 §22.9 的 ADBK/1 规则实现。仅供测试的旧原型不作为正式 ADBK/1 恢复点，不提供明文或弱验证回退；生产工具写入仍受 D03/D09 和完整配置事务门禁约束 |
| I17 | 只读工具配置读取原先仅有发现摘要，无法按契约展示受管字段；直接暴露原始 TOML 会泄露未知字段或认证内容 | D03、P3、P6、§8.5、§22.13 | 开发实施 | 采用 `ToolConfigReadView` 只读快照和 `tool_read_config` 命令；按平台路径、文件类型、大小和哈希边界读取，secret 字段固定脱敏，未知字段不经 IPC 返回；版本和写入能力未核实时保持只读 |
| I18 | 三种工具的原生日志路径、格式和增量语义需要逐工具版本证据，通用 JSONL 不代表生产兼容 | D03、U1、S1、§13.1、§22.13 | Claude/Codex/Gemini 主会话子范围由 I66/I67/I68 开放；其他继续实施 | Windows Claude Code 2.1.220、Codex 0.162.1、Gemini CLI 0.64.0 已接入只读发现、版本化解析和共享事务；旧Gemini JSON、归档/子Agent、完整轮次及其他版本/平台仍待核实，不把通用夹具作为外部适配证据 |
| I19 | 备份策略字段已有持久化设置，但没有进程内调度入口；直接按文件修改时间判断会因自动备份自身写库而重复触发 | D12、T13、§5.5、§22.9 | 开发实施 | 启动后每 60 秒读取策略；`on_change` 使用 operations 的最近更新时间与最近已验证数据库备份时间比较，`daily` 使用 UTC 24 小时窗口，`manual` 禁止自动创建；自动备份和手动备份共用 `backup_write_lock`。数据库恢复点先写入受保护暂存文件、刷新、校验后不覆盖原子发布，再登记索引；操作记录包含暂存相对路径、预期哈希/大小及文件发布状态。启动恢复只处理 operation 记录的固定路径：已发布文件必须匹配预期哈希/大小，登记暂存库则清理其 SQLite 辅助文件、校验后继续发布，再幂等补交索引；无法证明归属或完整性时保留现场并标记 `recovery_required`。数据库恢复点清理在自动备份成功后执行独立补偿动作；若进程在删除正文后中断，重试会在确认路径归属及引用保护后删除残留索引，且不虚报释放字节。设置页已扫描固定备份目录的普通文件占用、拒绝跟随链接并提示部分扫描；工具加密恢复点清理已接入独立命令，按三类恢复点分别保留最近 20 个、30 天及 2 GiB 总空间约束，正文哈希/大小和固定路径核验通过后按正文→密钥链→索引顺序清理；密钥链或索引失败保留可重试现场。数据库备份创建入口在写入前核实备份目录无扫描错误且总占用低于 2 GiB；自动策略达到上限时先触发清理，清理后仍无可确认空间则返回 `backup_unavailable`，不登记 pending 或发布文件。受管文件按修改细粒度触发仍待实现 原始工具恢复点的清理类型边界由 I55 明确：首次/接管始终保护，数量/年龄/容量策略仅清理无引用操作回滚点。 |
| I20 | 项目编辑页只保存名称和目录；旧预检以工具绑定版本比较所有资源，导致版本误报且无法表达资源绑定状态 | P13、§12.4 | 开发实施 | 按 §12.4 增加单事务实际配置采集、Provider／资源／绑定独立版本及 v2 快照；旧引用缺少版本时返回 `version_unknown`，不猜测历史版本。原生投影、工具专属 patch 和模型映射、快照四个 JSON 栏位分域存储及跨设备重关联尚未完成，不能将采集入口当作 P13 全项交付 |
| I21 | ZIP 安装缺少格式、上传、路径兼容和取消／恢复边界 | M10、§12.3 | 开发实施 | 按 §12.3 的受限本地 ZIP 契约实施；单独标识 ZIP 来源，不创建虚构仓库。格式校验、UTF-8 相对路径、NFC 规范等价/大小写别名拒绝、Unix 执行位元数据、取消、实体发布、失败记录和单 Skill 安装恢复已有定向证据；目标文件系统名称语义、跨平台执行权限和完整跨平台发布仍未验证。批量更新恢复已实现并有隔离数据库重启检查点测试；真实 GitHub 网络、桌面文件选择与 IPC、macOS／Linux 发布尚未验证 |
| I22 | 安装失败记录缺少完整版本及逐文件依据，重启后无法安全判断已发布、可继续或可清理 | M10、§12.3、§22.10 | 已实现并定向验证 | 单 Skill 计划在暂存前持久化；启动只分类；显式动作对哈希、来源和路径重核；支持已发布补交、完整暂存继续、部分暂存确认清理和旧记录保守结束；恢复动作独立幂等且元数据与操作结果同事务提交。批量更新使用独立 app 级游标、目标／暂存／备份清单哈希核验、原 operation ID 重试及同事务逐项检查点；取消与发布互斥，已提交结果保留。批次完成或取消后按登记哈希清理旧备份，不匹配或清理失败保留现场和重试入口。隔离 SQLite、重启、真实子进程退出、外部改写、取消清理重放和 Windows junction 测试通过；外部非协作进程竞态和真实桌面交互仍有限制，见 M10/M11 验收证据 |
| I23 | 主数据库不可读时，数据库备份索引也不可用；安全恢复要求在独立临时数据库中校验候选、关闭活动连接后替换主库，但未定义独立候选目录清单、恢复意图持久化格式、操作 ID/状态来源、替换中断后的启动判定及恢复前损坏库保留策略 | P8、T13、§4.4、§5.2、§5.3.1、§22.9、§22.13 | 开发实施 | 已决议并实现：只扫描固定 `config/backups/database/<uuid-v4>.db`，独立临时库执行完整性、版本和表集合校验；以 `config/recovery/database-recovery.json` 持久化 operation ID、候选哈希、阶段和暂存相对路径；发布前将原库及 SQLite 辅助文件隔离保留，发布失败只从隔离目录恢复，启动先在实例锁内重放或标记 `recovery_required`。bootstrap 命令在业务数据库未成功打开时可恢复，完成后要求重启；仍需真实桌面损坏库启动、跨平台文件替换和异常中断测试。 |
| I24 | §12.5 的旧本地快照子集按资源独立读取和提交，不能保证同一时间点的快照，并与 §22.6 的批量事务约束存在实施差距 | D12、T19、§12.5、§22.6、§22.13 | 开发实施；本地事务边界已决议 | 四类 SQLite 元数据采用同一读事务导出；导入冲突复核、资源写入、派生子操作及父结果使用同一 IMMEDIATE 事务。失败整批回滚，父操作保留可重试 ID；旧半提交记录保留原恢复依据，不能按新标记归零。依据为现有统一 SQLite 主存储、批量事务约束和本地故障注入测试；不改变外部写入、云同步格式或跨设备重关联门禁。 |
| I25 | 本地 ADSN 子集只提供全局 keep_local，未明确逐对象替换如何保留本机身份、保护预览后变更以及复用资源引用约束；项目名称参与冲突身份会漏掉同目录重命名冲突 | D12、T19、§12.5 | 本地元数据决议已实现并定向验证 | 使用 ask_each 与完整唯一的双哈希决议，在父写事务内重新计算冲突；项目以目录标识匹配，其余按唯一名称匹配，歧义拒绝。四类替换复用正常保存规则并保留 UUID；绑定集合明确替换，凭据不兼容、pending 和被引用模型安全失败，连接身份变化清除路由核实状态。原子回滚、混合选择、旧版重放和数据库重开测试通过；不扩展原生投影、资源实体或跨设备重关联能力。 |
| I26 | 同步目标尚无 CRUD，配置、认证槽位和恢复边界需要在开放能力前明确 | D06、D12、D16、T3、T4、§16.6 | 本地目标与凭据管理已实现并隔离验证 | 按 §16.6 使用 settings 与 sync 所有者凭据 pending；仅登记非敏感 HTTPS 目标，凭据通过系统密钥链前滚与恢复。WebDAV 传输及只读检查见 I27，内部索引发布与恢复见 I28；完整 ADSN/1、生产同步编排、S3 官方 SDK 仍待实现。管理成功不等于连接或同步成功。 |
| I27 | WebDAV 请求、安全网络连接、XML 验证、条件对象读写及只读检查的取消/中断语义尚未定义 | D06、D12、D16、T3、§7.5、16.6、22.12 | 合同已决议，底层传输与只读检查已实现并隔离验证 | 按 §16.6 执行逐请求 DNS 验证与连接固定、严格 DAV XML、有界流、密钥链认证及条件请求；检查结果不等于写权限。使用 quick-xml 0.42 作为唯一 XML 解析器，纳入 §22.2。真实 HTTP 隔离服务、取消、结果持久化和启动恢复已验证；真实账号、TLS/外部 DNS、Tauri IPC 与跨平台未验证。完整 ADSN/1 与生产同步编排未完成前不开放云同步写入，证据见[WebDAV 传输与连接检查](验证/2026-10-17-WebDAV传输与连接检查.txt)。 |
| I28 | 远端索引格式、归档上传与可见提交顺序、结果不明时重放和取消边界尚未明确 | D06、D12、T3、T4、§16.6、22.12 | ADIX/1 与内部条件发布/恢复已实现并隔离验证 | 按 §16.6 固定单头索引、独立内容哈希/ETag、不可变归档、条件索引发布及 operations 写前登记；恢复先读后判，不盲目覆盖或删除。隔离 HTTP、真实内存对象存储、取消边界、执行租约及数据库终态提交失败后重开核验已验证；归档持久化见 I29。完整 ADSN/1 和生产同步编排仍待实现，不开放写入 IPC；证据见[WebDAV 索引条件发布与恢复](验证/2026-10-17-WebDAV索引条件发布与恢复.txt)。 |
| I29 | 发布恢复依赖调用方重新提供归档字节，固定落盘目录、文件/数据库提交顺序及残留文件处理未定义 | D06、D12、T3、T4、§4、16.6、22.12 | 固定归档持久化与无字节恢复已实现并隔离验证 | 按 §16.6 先登记计划，再私有临时文件/fsync/不覆盖发布，再登记 ready；从固定目录核验恢复，冲突保留。文件边界/ready 提交故障、数据库重开、完整临时文件恢复、硬链接、损坏文件不联网及预算串行已验证；2 GiB 实际满盘、断电和跨平台仍未验证。预算包含残留且不自动驱逐，完整快照/秘密排除未完成前不开放写入 IPC；证据见[同步归档持久化与恢复](验证/2026-10-17-同步归档持久化与恢复.txt)。 |
| I30 | 现有本地快照缺少稳定身份、完整关联、模型能力/价格及 Skills 实体，不能充当完整云快照；联合采集、执行位与未知字段边界需要明确 | D06、D12、T3、T4、T19、§22.12 | 内部内容采集与归档往返已实现并隔离验证 | 按 §22.12 的 portable 白名单 DTO 和资源文件合同采集；保留旧本地格式，变化/未知语义/缺失引用时停止。真实 SQLite、文件变更、硬链接、ZIP 重复/权限/哈希/归属、取消及凭据引用排除有测试；秘密审查、导入重关联、生产同步和跨平台仍未完成或验证，不开放写入 IPC。证据见[完整快照内容与资源归档](验证/2026-10-17-完整快照内容与资源归档.txt)。 |
| I31 | 完整快照与本机稳定身份、关联要求、只读预览缓存和取消/重启边界尚未定义 | D06、D12、T3、T4、T19、§22.12、§22.13 | 只读预览合同已决议，实现及隔离验证完成 | 按 §22.12 对十类对象做规范化哈希比较，区分新增、相同、内容冲突和身份冲突；不按名称自动合并或复用凭据。主窗口二进制 IPC、只含摘要的操作收据、分页筛选、2 个运行任务/4 组缓存/16 MiB/5 分钟边界、取消优先与失败清理已实现。独立 /sync/preview 使用官方 shadcn/ui，取消迟到响应、焦点与窄屏有组件证据；真实 Tauri IPC、确认导入、凭据/目录关联执行和跨平台尚未完成或验证。证据见[完整快照只读预览](验证/2026-10-17-完整快照只读预览.txt)。 |
| I32 | 完整 profile 尚无产品导出入口；仅排除结构化凭据无法阻止自由内容夹带认证值，审查与下载间的内容变化、凭据检查失败和无正文恢复语义需要明确 | D06、D12、T3、T4、T19、§22.2、§22.12、§22.13 | 本地完整导出及有界内容检查已实现并隔离验证 | 按 §22.12 生成真实清单、用户确认后重采集和重查受管凭据，再返回 ADSN/1 二进制归档；同一操作 ID 不重用，终态失败不返回字节，取消结果丢弃，启动标记中断。独立 /sync/export 使用官方 shadcn/ui。已知认证模式检查有保守误报及未登记/自定义编码边界，不宣称任意秘密识别；旧子集及四类资源出口已由 I33 补齐同一内容检查；真实 Tauri/密钥链/跨平台、确认导入与云同步仍待完成或验证。证据见[完整快照导出与内容检查](验证/2026-10-17-完整快照导出与内容检查.txt)。 |
| I33 | 旧四类子集与 Provider/MCP/Prompt/项目单类导出尚未复用完整 profile 的内容检查，可能从自由字段携带认证材料 | D06、D12、P5、P13、M5、M8、T19、§22.12 | 共享配置导出检查已实现并隔离验证 | 复用 I32 的受管凭据清单、编码模式、语法检查和前后复核，Application 层在采集前持有凭据锁；失败不返回导出正文，格式保持兼容。五个旧 IPC 入口限定主窗口，无用户确认绕过项，不新增模拟结果。会话 Markdown、复制及原生投影不计入此增量，真实密钥链/Tauri/跨平台验证另记。证据见[配置导出统一内容检查](验证/2026-10-17-配置导出统一内容检查.txt)。 |
| I34 | Windows 各 config/locks 无公共目标锁域；发布锁在备份后才取得且重算间释放，无法覆盖整个配置事务 | D09、I15、P8、T14、§9.5、§22.8 | 已实现并隔离验证：Windows 限定范围；跨平台及生产工具未验证 | 本地固定磁盘、ASCII 目标文件名及核实后的真实父目录使用 Global\AgentDock.Target.v1.<SHA-256> 命名内核对象及各副本已有锁文件；命名对象原子创建成功者持有不可继承句柄，已存在即 lock_busy，不按 PID/时间抢占。当前用户与 SYSTEM 私有 DACL；进程终止最后句柄关闭自动释放。共享盘、UNC 和未核实卷拒绝，不增加用户目录或临时目录存储。发布锁在读原文件/恢复点前取得并持有到数据库终态，重算不重取；回滚按规范化路径排序一次取得全部锁。Unix 现有本副本锁不提升为跨副本能力；外部工具门禁保留。内部 I29 已登记硬链接恢复按 §22.8 专用路径核验，普通目标仍拒绝硬链接；证据见[Windows 跨副本目标锁](验证/2026-10-17-Windows跨副本目标锁.txt)。 |

| I35 | 完整快照预览仅逐对象比较；混合保留/替换可能产生悬空引用、稳定身份/名称和跨 Skill 目录冲突，尚无确认导入前的统一选择闭包与资源来源计划 | D06、D12、T3、T4、T19、§22.12 | 内部导入准备已实现并隔离验证；不开放提交 | 对全部非 identical 对象显式选择，绑定导入/本机对象哈希；只替换同类型同稳定 ID，不因名称碰撞删除或重编号本机对象。合并十类对象后统一验证引用和资源目录，再按最终 Skill 选择原始已核验字节。重交归档、复核有效预览/本机/凭据基线并检查内容；仅产生内存计划与关联要求。I36 已补内部 SQLite 原子提交/版本映射；资源可恢复发布、Application 提交/恢复编排、凭据及目录授权、IPC/UI 和生产同步仍待实现，不将准备成功视为导入完成。14 项新增测试与完整回归通过，证据见[完整快照导入选择与准备](验证/2026-10-17-完整快照导入选择与准备.txt)。 |

| I36 | 完整导入尚无十类元数据的同事务写入；直接复制来源 revision 会倒退或把跨设备历史引用误判为当前版本，模型/仓库/目录交换还可能触发唯一约束及级联删除 | D06、D12、T3、T4、T19、§22.12 | 内部元数据事务已实现并隔离验证；不开放产品提交 | 同一写事务复核规范化完整元数据及凭据清单基线、重建 I35 选择计划、映射单调版本并写入全部所选类型。新增行保留来源版本；已有行内容/版本变化用 max(本机,来源)+1，未变嵌套行不加版本。项目仅在来源当前版本且内容可证明一致时映射引用；无法证明且与本机版本相撞时 conflict，历史版本保持过期，不伪装当前。兼容本机凭据引用须显式授权，不导入/删除凭据。内部保存点及外层提交故障整批回滚，读回哈希及外键检查后返回；既有漂移/冲突/恢复状态保留。14 项新增测试和完整 481 项回归通过，证据见[完整快照元数据原子导入](验证/2026-10-17-完整快照元数据原子导入.txt)。资源实际发布、操作收据/恢复编排、凭据重新关联及 IPC/UI 仍待后续完成。 |
| I37 | Windows 同目录确定性临时名较长，普通 Win32 路径调用可能在原目标仍短于 MAX_PATH 时创建失败；此前仓库测试的资源前置发布已遇到该问题 | D07、D09、P8、T14、T19、§22.8、§22.12 | 原生接口修复已实现并在本机 Windows 验证；生产工具门禁保留 | 独立探针原始调查保留。CreateFileW 及两类原子发布共用已有真实父目录的扩展盘符转换，保留文件名大小写/Unicode，不依赖进程清单或系统开关，不改已登记临时名、操作 ID、锁身份或持久化路径；转换失败不进入原子调用，进入后沿用保守分类。7 项真实长路径发布/子进程恢复/冲突/锁测试及 2 项路径边界测试通过，完整 490 项中 486 通过、4 忽略、0 失败；见[Windows 长路径原子发布](验证/2026-10-17-Windows长路径原子发布.txt)。§22.8 限定输入及恢复边界；不新增 UNC/设备/链接/未知卷支持，不将三处接口修复视为完整导入、整个应用长路径或跨平台验收。 |

通用模块、状态机、错误处理和安全默认值直接按第 22 章编码，不因外部证据待核实而停止；开放外部文件写入、上游请求或凭据投影等能力前，须明确对应外部输入、输出、失败结果和验收样例，并满足本节的决议与门禁要求。已确定的固定数据目录、系统密钥链、四种协议、目标工具模式、全部优先级功能范围及性能目标不因待决项改变。外部证据冲突时保留只读／不支持基线，不以模拟成功、静默覆盖、丢弃语义或未声明默认策略替代决议。

I38（完整导入资源恢复点，2026-10-18）：I35/I36 尚无所选 Skill 原文件的批量加密恢复点，不允许仅把旧目录改名视为满足未知敏感文件备份要求。决议：先实现内部前置阶段，以 sync/app 操作的 portable_resource_backups 动作一次登记全部稳定文件身份及恢复点计划；原始文件统一使用既有 ADBK/1、独立 backup/<backup UUID>/<generation> 密钥链数据密钥及固定 config/backups/encrypted。先封存密文摘要/大小，再写密钥并回读，最后私有暂存/fsync/原子发布/解密核验后事务登记索引与进度。索引只保存密文摘要；相对文件名、源条件哈希/执行位只作为操作发布计划的一部分，绝对路径和正文只进加密载荷，不写备份索引或操作错误。已封存后不重建密文或换钥，最终/完整暂存可核验恢复，缺失/损坏/密钥不可用保留现场。资源、模型或工具配置不在此阶段写入；准备完成仅进入 waiting_user，不报告导入完成。取消在原子文件步骤之间生效，已创建恢复点及引用保留且受通用清理保护。启动中断保留计划并标记 recovery_required；恢复重新检查元数据基线及所选 Skill 的真实清单。复用 2 GiB 备份预算与现有上限，不新增明文目录/格式、不注册 IPC/UI；完整资源发布/回滚、目录和凭据授权及生产提交仍待后续编排。对应 P8、T3、T4、T19；实施状态与证据逐项记录，不提升整项验收。

I39（完整导入资源暂存，2026-10-18）：I35 的内存资源不能作为跨重启发布来源。决议：为最终选入 Skill 的完整目标文件清单建立内部 sync/app、portable_resource_stage 操作，先持久化全部文件身份、来源完整快照/元数据摘要、最终选择计划及凭据库存摘要，再将经过既有内容检查的目标字节写入固定 config/sync/incoming/<操作 UUID>/<文件身份哈希>.resource。文件名只由 Skill UUID 与受控相对路径求摘要，执行位作为最终发布声明保留，暂存文件本身不授予执行权限；不按相对路径在暂存区建立来件目录。复用私有临时文件、fsync、不覆盖原子发布及读回，逐文件同事务登记就绪和进度，计划 JSON 限 16 MiB，文件数/单份/总量沿用 portable 上限。incoming 独立累计 2 GiB、最多 40,000 个文件和 4,096 个目录；含未登记残留及临时文件，不自动删除或驱逐。预算锁覆盖扫描、发布、最终核验和状态提交，单文件仍取得规范化目标锁。

恢复重新核验完整本机快照、规范化元数据、凭据库存和密钥值及全部暂存字节，不相信历史 ready；完整临时文件或最终文件可继续，无字节恢复不能补造缺失文件。重新提交相同计划及已核验字节可以补齐尚未写入文件，但不能覆盖残缺/冲突现场；未知文件、链接、权限或哈希异常停止。内容检查覆盖受管凭据与已定义认证模式，不能保证任意编码秘密识别；不把此暂存当作已完成秘密审查的任意通道。取消在单文件原子步骤之间生效，最终事务重查取消；保留既有暂存且不提供清理捷径，启动中断标记 recovery_required。全部暂存就绪仅 running/waiting_user/pending；该阶段不发布、移除或修改现有 Skill/原生工具，不调用 I36，不绕过 I38 或关联授权。后续资源发布/回滚、联合提交及导入 IPC/UI 继续实施，不提升 P8/T3/T4/T19 整项状态。

I40（完整导入受管资源发布与回滚，2026-10-18）：将 I38 原文件加密恢复点及 I39 目标暂存绑定到新的 sync/app、portable_resource_publish 操作，先登记不可变计划、原目录清单及独立回滚文件操作 UUID，再修改固定 config/skills/<Skill UUID>。仅处理本应用固定受管目录，不投影原生工具配置，不启动路由，不自动提交 I36。所有所选 Skill 根锁及逐文件目标锁在源核验前取得并持有至最终状态事务；内部目标锁由已核验固定根及受控相对路径构造，允许父目录尚未创建及 Unicode 文件名，仍拒绝链接、网络卷和未知别名，不放宽通用原生工具目标锁。固定目录实例锁、每 Skill 根锁及数据库操作预约共同界定内部锁域，不能作为任意外部 Unicode 路径的跨副本证据。

原文件改写/删除之前重新核验对应 ADBK/1、密钥及源身份，目标文件重新读取 I39 私有暂存并做内容检查。删除旧文件使用哈希条件，改写使用同目录私有临时文件/fsync/原子发布；不将旧目录改名为明文备份。记录原目录以处理文件/目录形状转换及空目录恢复，只移除计划内且确实为空的目录，不递归删除。部分发布或进度/最终事务失败保留计划、密文及暂存；恢复按真实文件的 before/after 内容分类，不仅依据历史进度。原子阶段不强行取消，文件之间收到取消则先持久化 rollback 意图再恢复；回滚不可再次取消。回滚仅恢复计划内目标，第三方内容、额外目录/文件、链接或不可证明归属的残缺临时项均保留并标记 recovery_required，不覆盖冲突。

全部资源就绪仅 running/files_published/pending；现有数据库元数据仍是来源版本，期间 Skill 安装、更新、扫描、绑定和恢复入口须拒绝新的变更，启动保留恢复任务，不将部分文件误扫入库。显式回滚成功才标记 rolled_back，取消触发的完整回滚标记 cancelled；恢复依据继续受保护。完整导入产品必须后续将资源发布与 I36 元数据事务、凭据/目录授权和 IPC/UI 组成闭环，不能把 files_published 当作已导入。对应 P8、T3、T4、T19；本节先明确合同，实施及证据仍由逐项记录确认。

I40 兼容边界：Windows 支持普通文件的大小写改名，但来源保留目录与来件目录的大小写别名、目录与文件的折叠冲突在首次修改前拒绝，不把同一目录当作两个目标。Unix 执行位在原子发布后由同一核实句柄补齐并刷新；恢复允许正文已发布但执行位尚未补齐的中间态，最终必须核对声明执行位。内部确定性暂名可能比原文件名长，仅扫描器在父路径/暂名格式均合法时允许该长度增量，原资源相对路径限制不变；暂名与永久文件或目录身份碰撞即停止。完整暂存项清理须核对路径归属、正文和私有权限，残缺项不自动修补。回滚不依赖来件暂存或无关 Provider 凭据，仍必须核实独立 ADBK 密钥；恢复及回滚遇到任何第三方内容冲突均保留现场。

I41（完整导入资源与元数据联合提交，2026-10-18）：扩展 I40 同一父操作，新增可选的不可变元数据提交意图，必须在首次资源修改前与资源计划一起登记；不能在已发布资源后补附授权或把普通 I40 操作升级为完整导入。意图只保存经过既有内容检查的 portable 来件、完整选择、明确的兼容本机凭据保留 owner 集合和所选项目目录标识确认，以及请求摘要、预期重映射后元数据摘要和对象数；不复制原始本机正文、设备绝对路径或凭据值。所选项目的逻辑相对目录标识须逐项确认且与来件完全一致；这是导入逻辑配置的确认，不授予物理目录或原生工具写入权限，物理目录关联仍由对应功能明确处理。来件元数据沿用 8 MiB 限制，全父游标保持 16 MiB 上限且首次登记预留 1 KiB 收据空间；超限在修改资源前拒绝，不改用隐藏存储。

前置重建 I35 选择计划并核对 I38/I39 来源、最终选择和完整 Skill 目标清单，计算 I36 单调版本后的预期摘要；事务内检查凭据兼容性和显式保留授权，缺失授权、目录确认、秘密检查失败或基线变化均在首次生效文件改动前停止。资源阶段继续持有全部目标锁至最终 SQLite 提交；就绪后在同一写事务内复核取消和全部元数据/凭据基线，调用 I36 写十类对象并读回，核对冻结的预期摘要/数量，再登记 committed 收据和完成恢复状态。任何语句或外层 COMMIT 失败都不返回成功；业务行与收据共同回滚，已改资源及密文/暂存保留为 recovery_required，可继续同一方向或显式回滚原文件。

启动只分类中断，不自动写文件；显式恢复无需重新提交来件正文，重读持久意图并重查内容和现存密钥。无关元数据变化仍阻止前向提交，但不能阻止 I40 原文件回滚。已 committed 操作只返回绑定原请求的历史收据，不重放文件/数据库写入、不根据当前文件伪造新结果，也不允许只回滚文件。相同操作 ID 的不同请求、子操作或授权冲突；取消/回滚终态不返回已导入收据。原有不带元数据意图的 I40 仍仅 files_published。当前先实现内部联合执行链，不注册可绕过有效预览、来件复核及授权 UI 的 IPC；产品预览/导入交互、物理目录关联、凭据新建/重关联及云同步编排继续实施。对应 P8、T3、T4、T19，逐项状态按证据记录。

I42（完整导入产品编排，2026-10-18）：仅开放固定受管配置导入，不向原生工具投影、不联网、不自动关联物理项目目录。先以 I35 有效预览及原归档生成选择审查，展示明确的凭据保留 owner、缺失凭据项和项目相对逻辑目录；执行需绑定该审查摘要，逐项授权保留与目录确认，并明确接受缺失凭据仍需另行配置。连接不兼容的现有凭据仍拒绝，不能以接受缺失绕过。

执行前登记独立 portable_import_execute 父操作，保存通过共享内容检查的来件元数据、选择/授权、来源和审查摘要及三个固定子操作 UUID，不保存原始本机正文、归档字节或绝对路径。复用 I38→I39→I41；父操作登记后即使预览到期，允许显式重交哈希完全一致的归档并重核本机/凭据基线继续准备，不能替换授权。I41 已登记后无需归档或旧预览即可继续或回滚，成功仅以真实联合提交收据为依据。父状态登记失败不撤销已完成 I41，重放从子收据修复父状态且不重写用户后续修改。

准备阶段取消/放弃不修改生效配置，保留已生成的密文及暂存；发布后取消沿用 I40 先持久化回滚方向再恢复。父取消在 I41 登记、逐文件检查和最终事务内复核，取消与提交按 SQLite 事务顺序裁决，提交已完成时返回历史收据。启动仅分类，不自动执行文件写入。单实例只运行一个完整导入执行/恢复；二进制 IPC 使用 4 字节小端 JSON 长度、最多 4 MiB 参数、最多 64 MiB ZIP，主窗口限定，先取得运行租约再复制正文。独立 /sync/import 使用官方 shadcn/ui，展示进度、成功收据、待恢复任务及明确的继续/回滚入口。物理目录关联、新凭据配置、暂存释放和生产云同步不计入本增量整体验收。

I43（WebDAV 完整快照拉取与导入衔接，2026-10-18）：在已有安全传输上开放只读产品入口。先显式确认读取已登记目标当前 revision 的 ADIX/1，保存只含目标身份、强 ETag、规范化索引及摘要的十分钟审查收据；空目录返回明确的无快照状态。下载使用新操作 ID，绑定审查 ID/摘要、原目标及 revision，前后以强 ETag 条件读取索引并比较完整索引；按固定 snapshot UUID 读取归档，核对大小/内容哈希、完整 ADSN/1 manifest 哈希、snapshot ID、引用与全部资源，再对原始 ZIP（含注释）、manifest、元数据与全部资源执行共享秘密检查；远端审查索引/ETag 同样通过凭据检查后才持久化。失败或取消不返回归档字节，不写本机配置或远端对象。

两类读取以 operations(sync/sync) 登记，期间阻止目标/凭据修改，安全取消覆盖网络和内容检查，最终事务重查取消；同 ID 不重复读取或返回新字节。操作只持久化参数、索引与验证收据，不落盘原 ZIP、凭据或设备路径。启动将中断读取标为失败，释放目标占用，用户用新 ID 重新审查；无远端写入结果不明或文件恢复动作。并发复用 WebDAV 四任务槽，XML/索引/归档、DNS 固定、代理/重定向禁止、超时和认证脱敏沿用 I27。

主窗口只读命令返回审查摘要与二进制归档。独立 /sync/import 页面可选已登记 WebDAV 目标，确认远端版本后下载并进入同一完整预览/选择/审查/授权链；下载完成不算配置已同步，只有 I42 的真实联合提交收据才表示本机配置导入完成。浏览器内归档只作短暂传递，离页清理，不保存在 localStorage 或 Agent Dock 明文目录。远端上传、S3、双向冲突策略、残留清理及真实账号/跨平台验收不在此增量中假称完成。

I43 实施状态：已接通只读审查/完整下载/导入页面衔接，operations 严格绑定与终态取消、目标锁、启动中断分类、完整内容检查和主窗口命令均已实现。8 项定向、全量 579 项中 575 通过/4 忽略/0 失败、cargo check 及前端构建通过。真实本地 HTTP、SQLite/文件及内存密钥链隔离场景验证不代表真实公网账号/系统密钥链/桌面 IPC 或跨平台通过，证据见[WebDAV 完整快照拉取](验证/2026-10-18-WebDAV完整快照拉取.txt)。I43 阶段只开放读取，I44 补齐确认上传；T3 仍需真实环境与剩余整体能力验收，T4 的 S3 传输不计为完成。

I44（WebDAV 完整快照上传产品编排，2026-10-18）：上传只接受已登记 WebDAV 目标及 revision、I43 十分钟远端审查 ID/摘要（允许空目标）、I32 十分钟本机导出审查 ID/内容摘要，并明确确认自由内容无凭据及替换远端最新索引。以一个新 operation ID 先登记 webdav_upload_prepare（sync/sync），锁定目标后重新采集、比对审查并检查全部资源；准备记录仅保存授权及其摘要，不复制远端基线正文，完整计划在晋升持久化前按当前受管凭据检查。取消和持久化晋升在同一 SQLite 顺序裁决。通过后同一行原子转为 I28 webdav_publish，保存不可变 RemotePublicationPlan 与原上传授权摘要，归档走 I29 固定私有暂存/fsync/原子发布，随后才允许网络 PUT。失败不以空归档或新快照替代已确认内容。

准备中断且尚无发布计划时标失败/取消，不自动重建；已形成计划后只按原 operation ID、原目标/revision 和原私有归档显式恢复，复用 I28 的先读后判、强 ETag 条件索引提交及提交后读回。写请求发出后不强行终止；归档上传后可在索引写前安全取消，可能遗留的归档保留清理依据。索引写已登记后禁止取消，结果未知/本地提交失败保持 recovery_required，不能重新生成快照或盲目重发。历史完成重放只返回收据，不重新采集或写入。恢复前再次核对完整归档及当前受管凭据；响应 ETag/索引进入持久记录前检查秘密，失败保留上一步写前记录及恢复方向。

主窗口命令提供 prepare+execute、状态、待恢复列表、显式恢复；独立 /sync/upload 使用官方 shadcn/ui 显示本机清单、远端版本、目标和两项明确确认，进度/取消能力来自真实 operations 状态。恢复不受原审查 TTL 限制，也不声称上传冻结之后的本机新修改；新内容须重新审查。上传成功仅表示完整归档与最新索引已核验，不代表另一台设备已导入。S3、双向自动同步、远端残留删除/本地归档清理、真实账号/Tauri/密钥链及跨平台验收仍按各自要求继续实施，不计为本增量完成。

I44 实施状态：同一操作的准备→不可变计划→私有归档→条件发布→读回→历史/中断恢复已接通，独立 /sync/upload、状态、恢复、取消及两项确认使用官方 shadcn/ui。9 项定向通过；全量 588 项中 584 通过、4 忽略、0 失败，cargo check 和前端构建通过。新增审查后凭据变化命中远端 ETag 的回归，确认准备记录不复制基线、计划不落库且无归档/PUT。仅隔离 HTTP/真实 SQLite、文件与内存密钥链证据，真实账号、Tauri/密钥链和跨平台未验证，不能计为 T3 全项完成；见[WebDAV 完整快照上传](验证/2026-10-18-WebDAV完整快照上传.txt)。

I45（本地 outgoing 同步归档保留与清理，2026-10-18）：默认保留，不自动驱逐。分页列出已登记 WebDAV 发布的本地归档状态；仅终态发布且 operations 无待恢复状态的单个归档可经二次确认清理。输入为新 UUID v4、原发布 ID/revision、原归档 SHA-256/大小及明确确认，不接受路径、正文或远端对象地址。删除只发生在程序固定 config/sync/outgoing/<原发布 UUID>.adsn.zip；复用归档预算锁和规范化目标锁，拒绝链接、未知类型、权限/大小/哈希变化，保留未知文件和临时项。不删除远端对象，不改远端孤立对象 cleanup_status。

清理以独立 sync/app operations 保存授权摘要和原文件身份。核验期间可取消；删除意图与最终取消检查在同一事务裁决，进入删除后不可强行取消。删除前再次核对文件哈希；删除后刷新目录，再以同一 SQLite 事务标记原归档 removed 和清理完成。缺失文件只记 already_absent，不伪造释放字节。删除意图后错误、结果提交失败或退出中断保留 recovery_required，显式恢复仅处理原路径/哈希，不重新生成归档；原文件已缺失时只补交不存在收据。尚未进入删除的中断标失败/取消，不自动继续。相同操作 ID 同授权只返回历史或提示恢复，授权变化拒绝；完成后即使同名文件重现，历史重放也不再删除。跨进程锁只协调 Agent Dock，不能消除不协作外部写入在最终哈希核对与 unlink 之间的竞态。独立 /sync/archives 使用官方 shadcn/ui 显示状态、失败/恢复与二次确认；真实跨平台及外部环境验收另记。该增量不涵盖 incoming 暂存/加密恢复点或远端残留清理，整项验收不提升。

I45 实施状态：独立 Domain/Repository/Platform/Application/Command 及 /sync/archives 已实现；分页遵循主窗口 cursor 字符串、limit 1～200（界面 50），只展示登记元数据，实际存在性/哈希在清理时核验。8 项定向覆盖真实归档删除、已完成远端上传历史保留、恢复保护、未知/变更/硬链接拒绝、取消、删除后收据失败与数据库重开、53 项同时间分页。全量 596 项中 592 通过、4 忽略、0 失败；前端构建和隔离交互验证通过。真实 Tauri/系统密钥链、进程崩溃及 macOS/Linux 未验证，incoming/恢复点/远端残留清理仍待完成，不提升整项验收；见[本地同步归档清理](验证/2026-10-18-本地同步归档清理.txt)。

I46（S3 官方 SDK 只读索引检查，2026-10-18）：使用 aws-sdk-s3 1.152.0（Rust 最低 1.94.1，本机 1.97.1），只启用 Tokio/HTTP 1.x，禁用默认 HTTPS 客户端和 SigV4a；通过 Smithy HttpClient 接入已有 reqwest/rustls 与平台 DNS，不自行实现 SigV4。直接构建服务配置，仅从已登记目标和系统密钥链取得 Access Key ID、Secret Access Key、可选 Session Token，不使用 AWS 环境变量/配置文件/实例元数据或默认凭据链。SDK 重试禁用；不启用 S3 Express 会话、ARN/Access Point 或跨区域自动重定向。

仅允许普通存储桶、已登记 HTTPS 根端点与相对前缀，支持 path-style 与 virtual-hosted-style；最终签名请求必须符合原端点/桶的主机、端口、固定前缀与 agent-dock.index.json 键，拒绝任意地址、非 GET 方法和其他对象；仅允许 SDK 固定的 x-id=GetObject 查询项（或无查询串），禁止调用方传入查询选项。前缀原有重复斜杠保留，HTTPS 下带点桶名允许 SDK 回退到原主机的 path-style；拒绝 S3 Express/Object Lambda/MRAP 专用桶后缀。每次实际 HTTP 请求重新解析 DNS（5 秒）并拒绝任一非公网地址，固定解析结果、禁用系统代理/重定向/reqwest 自动重试；连接 10 秒、整个检查 30 秒、最多 4 并行。只读取固定 ADIX/1 索引，响应至多 1 MiB，拒绝压缩编码、异常 ETag、重复/未知索引字段以及不可信 XML DTD；SDK 和 HTTP 底层错误只转换稳定错误码，不持久化或记录原错误/正文/Header/URL。

GET 成功时校验完整 ADIX/1 与强 ETag，保存结果前按当前受管凭据检查；仅明确 404 NoSuchKey 可表示目标响应但索引不存在，403 不推断为空目标，NoSuchBucket/重定向/不明确 404 均失败。检查成功不证明上传权限、条件发布兼容性或完整同步已完成。输入绑定主窗口、新操作 UUID、目标 ID/revision 和确认；operations(sync/sync) 期间阻止目标/凭据修改，安全取消覆盖网络和读取，终态事务复查取消，启动只将中断只读检查标失败，不自动重发或伪造远端状态。结果只保存非敏感目标版本、耗时、状态码、索引版本/摘要及稳定错误码，不保存凭据或完整服务器文本。产品入口由云同步目标页的明确检查确认触发，沿用官方 shadcn/ui；S3 快照下载/上传、双向策略和真实账号/跨平台仍另行实施/验收。

来源：AWS SDK HTTP 自定义客户端文档 https://docs.aws.amazon.com/sdk-for-rust/latest/dg/http.html ；GetObject 权限/404/403 与普通桶寻址规则 https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html ；crate 发布/MSRV 与所需依赖以 https://crates.io/api/v1/crates/aws-sdk-s3/1.152.0 及实际 Cargo.lock/下载源码核对（2026-10-18）。

I46 实施状态：已接通官方 SDK 签名的只读索引检查，独立 S3 Domain/Repository/Application、受限 Smithy HTTP 连接器、主窗口命令、启动中断分类和云同步目标页确认/状态/取消均已实现。13 项新增加 1 项既有 S3 凭据定向测试通过；全量 609 项中 605 通过、4 忽略、0 失败，cargo check 和前端构建通过。Windows 本地 HTTP/SQLite/内存密钥链及真实 React/shadcn 组件 API 替身验证，不代表公网 S3 账号、实际 Tauri/系统密钥链或 macOS/Linux 通过；S3 完整快照下载/上传、条件发布、双向同步仍待完成，T4 不提升整项状态。见[S3 官方 SDK 只读索引检查](验证/2026-10-18-S3官方SDK只读索引检查.txt)。

I47（S3 完整快照读取与导入衔接，2026-10-18）：复用 I43 的 ADSN/1 审查、下载收据及完整导入流程；将协议无关 DTO、SQLite 读取状态和内容核验集中复用，WebDAV 既有命令/收据 action 保持兼容，S3 使用独立 s3_snapshot_review/download action 和主窗口命令。来源以已登记目标 ID/revision 绑定，严禁跨协议复用审查；审查有效 10 分钟，身份/摘要/版本/有效期不符在发起网络之前拒绝，未确认不下载，已用 operationID 不重发。

S3 使用 I46 官方 SDK 与受限连接器，只增加固定前缀下 agent-dock.snapshot.<UUID v4>.adsn.zip 的 GET；归档身份与期望大小来自已成功审查的 ADIX，最大 64 MiB，错误正文仍至多 1 MiB。下载前后均以 SDK If-Match 读取同一索引，必须强 ETag 与完整索引完全一致，412/已删除/变化立即冲突；忽略条件的服务若返回不同 ETag/内容同样拒绝。归档 ETag 仅按 HTTP 不透明标识处理，不冒充内容哈希。固定键/空正文/查询白名单、DNS/代理/重定向/重试/凭据规则沿用 I46，每次请求 30 秒、下载网络阶段最多 90 秒、并发 4；安全取消覆盖读取和后台解压/内容审查。

完整字节需核对索引给出的归档大小/SHA-256、清单 SHA-256/快照身份，以及全部 ADSN 资源/元数据；当前受管凭据/认证语法检查包含索引/ETag、下载收据、归档、解压资源及路径，不能仅检查 ZIP 压缩字节。结果持久化在凭据锁下最终裁决取消；SQLite 收据提交成功之后才返回二进制，失败保留操作供启动分类。只读中断下次启动标失败，不重发、不把下载当成本机导入成功。界面在 /sync/import 选择 WebDAV 或 S3，先审查再明确确认下载；交给现有选择、关联授权、加密恢复点/暂存、资源与元数据联合提交闭环。S3 上传/条件发布、双向策略、真实账号/平台验收仍后续独立实现。

I47 实施状态：已接通官方 SDK 的完整 S3 快照审查/条件读取、共用内容与凭据核验、下载收据和 /sync/import 导入衔接。共用读取仓库由 webdav_snapshot_repository.rs 移至 snapshot_read_repository.rs，旧 WebDAV DTO/命令/action 保持兼容。9 项新定向通过；全量 618 项中 614 通过、4 忽略、0 失败，cargo check 和前端构建通过。真实本地 HTTP/SQLite/文件/内存密钥链及实际 React/shadcn 组件 API 替身有证据，不代表真实 S3/Tauri/系统密钥链或 macOS/Linux 通过；S3 上传/条件发布、双向同步等仍未完成，T3/T4/M16 不提升整项状态。见[S3 完整快照拉取](验证/2026-10-18-S3完整快照拉取.txt)。

I48（S3 完整快照上传与条件发布，2026-10-18）：沿用 I44 本机/远端双审查、显式自由内容/远端替换确认、同 ID 准备晋升和私有 outgoing 归档，扩展为协议共用发布/上传状态机；WebDAV 原 IPC/action/请求哈希兼容，S3 独立 s3_upload_prepare/s3_publish action 和主窗口 IPC，原协议的审查/恢复 ID 不得用于另一协议。目标 revision、审查 TTL、凭据锁/内容核验、持久归档、预算/目标占用、写前登记/租约与原计划恢复沿用 I44，不能另采新内容替代待恢复归档。

S3 PutObject 仅允许固定前缀下的 UUID v4 快照键和索引键。归档大小须与对象授权一致且不超过 64 MiB，索引须为完整合法 ADIX/1 且最多 1 MiB；只支持单次有界内存 PutObject，不开放 multipart/ACL/tagging/任意对象。官方 aws-sdk-s3 1.152.0 的 put_object 输入源码声明 If-None-Match:* 创建、强 If-Match 替换及 409/412 条件冲突；仅采用这两种条件，归档只能创建。使用 SDK checksum_sha256 和 Content-Length，连接器核对方法/键/条件/签名正文摘要/校验和/正文长度，禁隐式 retry、代理、重定向及额外查询；签名响应/错误正文仍最多 1 MiB，PUT 单请求 30 秒。SDK 对 409 的重试建议不改变本应用不自动重试的合同。

PUT 已进入发送边界时，超时/网络/无效成功响应均按结果未知保留恢复依据，写请求不强行取消；提交索引期间禁取消。成功要求 HTTP 200、有效强 ETag，且通过随后 GET 核对完整索引、归档大小和 SHA-256；不将 ETag 当内容哈希。归档创建竞争或结果未知在原操作恢复时先 GET 核验；索引已是本次提交时仅读回修复收据，不重复 PUT。409/412 不报告成功，不用新 UUID 绕过冲突。启动只分类，不自动联网恢复。当前内容/持久收据中的受管凭据检查与 WebDAV 共用，失败不返回成功。界面复用独立 /sync/upload 的官方 shadcn/ui，新增 S3 目标、协议状态/恢复入口；真实 S3 服务验签、TLS/系统密钥链/Tauri 及跨平台另列未验证，双向同步与远端残留清理不因本增量宣称完成。

I48 实施状态：已接通官方 SDK 单次有界 PutObject、归档创建与索引条件替换、写前登记/租约、归档和索引读回、结果未知恢复及 S3 独立主窗口命令；协议共用发布状态机、加密 outgoing 归档和 /sync/upload 双协议 shadcn/ui 页面已接入。9 项上传定向测试通过；全量 627 项中 623 通过、4 忽略、0 失败，cargo check、cargo fmt 检查、git diff 检查及前端构建通过。证据见[S3 完整快照上传](验证/2026-10-18-S3完整快照上传.txt)。验证范围仍限于本地 HTTP/SQLite/文件/内存密钥链和浏览器 API 替身；真实 S3 服务端条件语义、账号/TLS、系统密钥链、Tauri/进程崩溃及 macOS/Linux 未验证，双向同步、incoming/恢复点/远端残留清理仍未完成，T3/T4/M16 不提升整项状态。
I49（同步只读预览身份与生命周期，2026-10-18，实施责任：Agent Dock 开发）：原 SyncRequest.snapshot_id 未区分新导出归档身份与远端预期身份，重新编码 ADSN/1 又总会生成新 UUID，不能据此判断内容同步。结论：本阶段只开放远端索引身份预检，三个方向均将 snapshot_id 定义为调用方预期的远端 UUID v4；返回 snapshotId 原值与实际 remoteSnapshotId。无索引为 remote_empty；远端身份相符为 remote_identity_matches；不符为 conflicts_detected，conflictCount 只表示 0/1 个索引身份冲突，不冒充对象冲突总数。manifestHash 仅来自已核验远端索引，无索引为 null。本机完整元数据、资源路径和未压缩正文经 I32 capture_checked 采集/检查后，复用 I32 content_hash 返回独立 localContentSha256；它是采集时本机内容摘要，不含随机归档 ID/时间，不代表远端内容哈希。不再返回 up_to_date 或 ready_to_publish：索引身份相同不能证明本机与远端配置一致，也不能证明写权限、完整对象差异或同步成功。

I49 生命周期：主窗口命令先占协议共享的四个传输槽位和一个完整导出租约，准备阶段的取消 Token 与 task_cancel 共用。持凭据锁读取已登记目标及本机密钥链并检查本机内容；本机检查失败不登记读取操作、不发网络请求。准备成功后复用 I43/I47 的 operations(sync/sync) 只读审查（webdav_snapshot_review/s3_snapshot_review action），注册时再次核对目标/revision、目标占用和操作 ID；已准备对象同时持有不可变请求与连接，网络阶段不接受另一组请求参数。读取只允许固定索引 GET，使用原有 DNS/代理/超时/重试/强 ETag/ADIX 校验边界；取消轮询贯穿网络，终态再次核对取消。最终按当前受管凭据检查远端索引和收据，数据库成功提交后才返回结果。失败只存稳定错误，提交失败保留读取记录；启动按既有只读读取恢复规则标为中断失败，不自动联网、重发或推断同步结果。同操作 ID 不重新登记成功记录，目标/凭据变更在已登记读取完成前被阻止。这里只保存远端审查收据，不持久化本机资源正文或通用同步执行授权。

I49 实施位置：application/sync_preview_service.rs、commands/unsupported.rs、domain/sync.rs、src/api.ts；复用 portable_export_service.rs、snapshot_read_service.rs 和 repository/snapshot_read_repository.rs，无平行主存储。新增 WebDAV 11 项与 S3 3 项用例，随全量 641 项回归通过（637 通过、4 忽略、0 失败）；cargo check、cargo fmt 检查、前端构建及差异检查通过。证据位于 tests/webdav_http/sync_preview.rs、tests/s3_http/sync_preview.rs 和[同步只读预览](验证/2026-10-18-同步只读预览.txt)。sync_execute 继续返回 unsupported_version，通用双向 incoming、逐项冲突执行、同步恢复及远端残留清理尚未形成闭环；已具备的 I42 本机完整导入及 I44/I48 专用确认上传不受此门禁扩大。真实账号、TLS/外部 DNS、系统密钥链、Tauri IPC 和跨平台未验证，T3/T4 状态不提升。该决议明确 §22.2、22.12、22.13 的 SyncRequest/SyncPreview 语义，不改变需求目标；双向执行合同仍须独立补齐。

I50（完整导入 incoming 暂存清理，2026-10-18，实施责任：Agent Dock 开发）：清理仅接受新的 UUID v4、原完整导入父 ID、stage ID、完整暂存计划 SHA-256 和明确确认，不接受路径。原父操作须 committed/cancelled/rolled_back 且 recovery_state=completed；存在发布时须核实父子授权、暂存清单及真实终态。其他引用同一 stage 的父/发布操作有未完成恢复依赖时拒绝。未与完整导入关联的暂存仍保留。分页列表只返回身份、摘要、计划文件数/大小及保护状态，不暴露正文或原始路径。

清理与暂存共用 incoming/resource-budget 锁，覆盖核验、删除及数据库终态；登记时以事务预约 stage.cleanup_status=pending，新的暂存重放和发布不得复用已预约/清理的 stage。删除前完整核验固定 incoming/<stage UUID> 清单、普通文件、私有权限、单链接、大小及哈希；未知文件/目录、残缺临时项、链接或改写冲突保留现场。仅未就绪项允许原操作确定性临时名且仍需完整核验，不能借清理修复残缺内容。核验阶段可安全取消，取消/失败释放预约；持久 deletionStarted 后不可强制取消，逐文件删除、目录刷新及检查点登记，最后仅移除已核实的空 stage 目录，绝不递归删除。incoming 尚不存在时允许建立空预算目录以取得同一锁，禁止创建 stage 或内容。再次核验不能消除不协作外部写入者的最终竞态，延续 §9 的冲突边界。

每项删除结果只保存 removed/already_absent，不保存资源正文。恢复继续原计划和进度；已登记删除项重新出现即停止，缺失项不假报释放空间，删除成功但检查点未提交的项恢复时按 already_absent 处理，因此确认删除量允许低估。最终成功与 stage.cleanup_status=completed 同一事务提交；删除开始后的失败保留 pending 和 recovery_required，启动只分类，不自动删除。原导入/发布历史收据、活跃 Skill、ADBK 恢复点及密钥、outgoing 和远端对象均保留。主窗口命令、独立 /sync/incoming 路由和第三方 shadcn/ui 提供确认、进度、取消和显式恢复；此合同不解除 T3/T4 的双向同步或备份清理门禁。

I50 实施位置：`domain/incoming_cleanup.rs`、`application/incoming_cleanup_service.rs`、`repository/incoming_cleanup_repository.rs`、既有 `platform/portable_resource_stage.rs`、`commands/incoming_cleanup.rs`、`src/components/sync-incoming-page.tsx`；暂存读取和发布登记复用同一清理预约门禁，历史父/发布解析仍由原 Repository 负责。11 项新增真实 Windows 文件/SQLite/内存密钥链测试随全量 652 项通过（648 通过、4 忽略、0 失败）；cargo check、格式检查和前端构建通过。独立路由、第三方 shadcn/ui 确认/取消/恢复、窄屏和主题对比度有浏览器组件替身证据；TypeUI MCP 未提供可调用工具，沿用项目 `typeui-fundamentals`。真实 Tauri/系统密钥链、进程崩溃、macOS/Linux 未验证，通用双向同步、未关联暂存及恢复点/远端残留清理仍待完成，T3/T4/M16/T19 不提升整项状态。详见[完整导入暂存清理](验证/2026-10-18-完整导入暂存清理.txt)。

I51（云端快照选择拉取与持久来源，2026-10-18，实施责任：Agent Dock 开发）：复用 I42 完整导入父任务，不建立平行同步状态机。`PortableImportExecuteRequest` 可选携带 `remoteSource { protocol, download, snapshot_id, manifest_sha256 }`，其中 download 是 I43/I47 的原确认下载请求；旧请求缺省时省略此字段的序列化，保持历史持久身份摘要兼容。进入父登记事务前不修改文件；事务内核验原协议、目标/revision、成功下载及原审查收据、完整 head/快照/manifest/archive/大小绑定，归档哈希须等于当前导入计划。任意伪造、失败/取消下载、错误目标或已变化配置拒绝登记。成功下载收据证明取得的历史快照，不证明执行时仍是远端最新；不重新要求其十分钟审查期限，I42 本机预览/选择及授权期限照常校验。

I51 预约与恢复：登记时与同步目标编辑/凭据变更/其他远端任务共用 SQLite 目标占用裁决；父登记后直到真实 committed/cancelled/rolled_back 且 recovery_state=completed，阻止该目标编辑、删除、凭据变更和新远端操作。来源进入原父身份摘要，恢复只能使用原来源、选择和归档；不自动联网获取后续版本，不自动改变方向。原 I42 取消、加密恢复点、资源暂存/发布、联合提交及启动分类继续生效。部分文件已发布或 SQL 提交失败保留原恢复依据；父完成状态提交失败时仍保持目标占用。历史状态与待恢复列表返回来源，只有真实联合提交收据才显示拉取已应用。本地文件导入仍可使用原 /sync/import；新增独立 /sync/pull 云端入口，前端使用第三方 shadcn/ui 展示固定来源、逐项选择、明确授权及实际恢复状态。拉取不写远端，不传播删除；通用 sync_execute、双向合并上传及远端残留清理仍未完成，不能据此提升 T3/T4 整项验收。

I51 实施位置：`domain/portable_execution.rs`、`repository/portable_execution_repository.rs`、`repository/snapshot_read_repository.rs`、`repository/sync_target_repository.rs`、`src/api.ts`、`src/components/remote-snapshot-source.tsx`、`src/components/portable-import-page.tsx` 和独立 `/sync/pull` 路由。8 项新增真实 HTTP/SQLite/本机文件测试及已有 WebDAV/S3 完整下载导入测试验证来源绑定；全量 660 项中 656 通过、4 忽略、0 失败，cargo check、格式检查、前端构建和差异检查通过。浏览器组件 API 替身验证确认门禁、原证明交接、真实状态渲染、原 ID 恢复、390px 布局及浅暗主题；替身已卸载。真实公网 WebDAV/S3、TLS/DNS、Tauri IPC、系统密钥链、真实进程崩溃、macOS/Linux 未验证，通用双向执行与删除传播尚未完成，T3/T4/M16/T19 保持原验收状态。证据见[云端拉取来源与恢复](验证/2026-10-18-云端拉取来源与恢复.txt)。

I52（双向选择合并与两端分阶段提交，2026-10-18，实施责任：Agent Dock 开发）：新增版本化双向执行合同，复用 I35/I42 的完整逐项选择、来源证明和关联授权以及 I28/I29 的条件发布与私有 outgoing 归档。合并是按稳定身份选择的保留式合并：本机独有对象保留，来件缺失不表示删除；无 tombstone 时不传播删除。基于同一原本机快照计算 rebase 后的最终内容摘要，审查返回该摘要与原 I42 关联审查；执行需确认最终摘要、原远端替换和自由内容不含凭据。计划只接受已登记目标与成功下载证明，不接受裸路径/URL/认证字段。原 SyncRequest/I49 保持原语义；旧 sync_execute 不接受该版本化请求。

I52 持久与顺序：双向父记录与 I42 导入子记录在同一 SQLite 事务中登记，冻结原选择、完整子身份、最终内容摘要和 RemotePublicationPlan。任何文件发布前检查完整父记录及合并正文；先按固定 plan 将最终完整归档私有写入/fsync/原子封存并读回，再执行 I42 本机联合提交；只有本机真实联合提交收据与冻结目标元数据相符后，才能登记/领取远端发布租约。远端发布始终使用冻结归档与原 head 的 If-Match，不重新采集本机替换计划；本机在应用之后的用户修改保留，单独参与下一次同步。全部保留本机的选择仍须有真实零变更本机检查/收据，不能伪造本机提交。远端为空时通过既有确认上传入口初始化，未下载版本不能作为双向合并来源。

I52 目标预约与失败：父占用同一目标；仅持久父中验证身份、摘要和目标的导入/发布子 ID 可穿过父预约，其他目标编辑/删除/凭据变更/读写均拒绝。发布子另存父身份，缺失或不匹配的父证明不能领取发布租约，直接调用普通上传/发布恢复入口不能绕过本机提交门禁。本机成功但远端未完成显示 local_applied/remote_pending，而非整体成功。结果未知按 I28 原发布 ID 恢复；冲突/失败终态保留两端真实结果，不自动回滚已提交本机，也不重新生成归档重试。启动只分类中断与保留预约，不自动联网。

I52 取消与放弃：准备/本机可取消阶段传播原导入取消；远端取消遵守已登记的请求与索引写入边界，原子提交阶段不强行中断。归档未完整冻结且无本机副作用时，可显式放弃；完整临时/最终文件可核验继续，残缺/缺失不重新编码替换哈希。放弃须逐一核实导入资源与远端发布子处于真实安全终态；本机未提交可回滚原文件，本机已提交则保留本机结果，远端结果未知时禁止释放预约。所有结果/阶段提交失败保留父/子原操作及恢复依据；清理不得删除活动父引用的 outgoing 或导入暂存。

I52 实施位置：`domain/sync_execution.rs`、`repository/sync_execution_repository.rs`、`application/sync_execution_service.rs`、`commands/sync_execution.rs`，复用 I42 导入和原 WebDAV/S3 发布模块；`src/api.ts`、`src/components/portable-import-page.tsx`、`src/components/sync-execution-status.tsx` 与独立 `/sync/run` 使用现有第三方 shadcn/ui。新增 WebDAV 11 项及 S3 官方 SDK 2 项真实隔离 HTTP/SQLite/文件测试通过；全量 673 项中 669 通过、4 忽略、0 失败，cargo check、格式、前端构建及差异检查通过。浏览器组件 API 替身验证三项确认、零变更合并、两端分别结果、原 ID 恢复、未知结果放弃门禁、忙碌/取消边界、键盘焦点及 390px 布局。真实公网服务端/TLS、Tauri IPC、系统密钥链、进程崩溃与 macOS/Linux 未验证；未登记发布子的已冻结父归档尚未接入清理列表，删除传播与远端残留清理仍未实现，T3/T4/M16/T19 整项状态不提升。证据见[双向同步分阶段提交与恢复](验证/2026-10-18-双向同步分阶段提交与恢复.txt)。

I53（未登记远端发布的双向归档清理，2026-10-18，实施责任：Agent Dock 开发）：沿用 I45 的固定 outgoing 单文件清理，不创建虚假的远端 publication journal。归档列表将已登记发布与仅有 I52 持久父计划的最终归档按创建时间/预留发布 ID 合并分页；后者返回明确的 syncOperationId，publicationStage 为 null，未封存显示 pending，不将计划当作文件存在证明。已登记子操作后只保留发布来源一条记录。清理请求可选携带 syncOperationId；缺省仍为原发布来源，序列化省略 None 以保持旧请求摘要。父来源要求该父完整身份和预留发布 ID 一致、无任何同 ID 子记录、父真实结束且 recovery_state=completed，本机导入/资源发布均有安全终态或匹配的联合收据，无其他活动父引用；活动、未知或损坏来源不授权删除。原 revision、归档 SHA-256/大小及二次确认同时绑定，不能仅凭文件名清理。

I53 删除与恢复复用预算锁/归档目标锁、私有权限/单链接/大小/哈希校验、删除意图、逐操作取消边界和启动分类。同一事务提交清理结果及原父 archiveRemoved/revision；结果提交失败保留原清理 ID，显式恢复只核对原最终文件，不重建归档，不重新执行同步。最终文件缺失不虚报释放字节；重新出现的终态文件不因旧授权重放而再次删除。只处理固定最终 .adsn.zip，临时/未知文件、生效配置、恢复点、远端对象和历史收据保留。父记录的初始 revision=0 是有效 CAS 基线，仅带 syncOperationId 的来源可按该实际版本清理；原发布来源仍要求正 revision。原父 view 的冻结字段仍表达历史封存，持久 cursor 新增可缺省的 archiveRemoved（旧记录默认 false），不改不可变 plan 身份；SyncExecutionView.archiveRemoved 同时反映原父或真实发布 journal 的 removed 状态，页面明确显示本地副本已清理。该合同的实现与验证结果另行登记，不据合同文本宣称交付。

I53 实施位置：`domain/sync_archive.rs`、`repository/sync_archive_repository.rs`、`repository/sync_execution_repository.rs`、`domain/sync_execution.rs`、`src/api.ts`、`src/components/sync-archives-page.tsx` 和 `src/components/sync-execution-status.tsx`；复用原 Application、命令与 Platform 清理管线，无新增主存储或 publication journal。新增 9 项真实文件/SQLite/隔离 HTTP 夹具测试通过，包含真实本机提交后放弃、旧摘要兼容、混合分页、取消、篡改和删除后收据故障重开；全量 682 项中 678 通过、4 忽略、0 失败，cargo check、格式、前端构建和差异检查通过。真实 Tauri、系统密钥链、进程崩溃及 macOS/Linux 未验证，临时/未知文件、远端残留与其他同步范围继续待交付，T3/T4/M16/T19 保持未完成。见[未发布双向归档清理](验证/2026-10-18-未发布双向归档清理.txt)。

I54（配置重算的发布前恢复依据，2026-10-18，实施责任：Agent Dock 开发）：字段发布器每次准备临时文件前调用 Application 检查点，先登记本次确切 before/after 哈希，再允许 fsync 与原子发布；不能在发布后才登记重算结果。仅在前一次明确未发布、全部受管字段（含凭据槽位）语义未变时重算，沿用目标锁，总共最多三次尝试。凭据槽位只在进程内比较指纹，不把明文或单字段指纹放进 IPC、pending 或日志；缺失、null 与空字符串有区别。

I54 重算在同一数据库事务内切换活动文件基线、清除旧活动回滚引用、回到 preparing 并推进尝试序号；旧首次写入与回滚密文和索引仍保留，绝不覆盖原始首次恢复点。新基线取得独立加密回滚恢复点并登记索引后才能再次发布，从而回滚保留重算前已接受的未知字段修改。恢复点或检查点失败时停止，原目标保持外部当前内容；发布后中断按本次 before/after 与本次密文核验恢复，不猜测正文或重放前向写入。整个发布/重算过程沿用备份锁→目标锁顺序并持有到数据库终态，防止清理恢复依据；只允许改写已核实当前模式声明的字段。同一目标存在未结束 pending 时不允许新配置操作占用；启动仍只分类中断。当前仅修复通用配置管线，不解除 D03/D07/D09 生产工具门禁，也不代表 Provider 凭据投影、真实桌面或跨平台验收完成。实施结果和故障证据另行登记。

I55（原始工具恢复点的清理保护，2026-10-18，实施责任：Agent Dock 开发）：核对 I54 时发现现有工具恢复点清理把 tool_first_write 与 tool_takeover 纳入按类型年龄清理，与 §5.6“清理不包含首次写入备份或路由接管恢复点”的约束冲突。结论：两种原始恢复点始终标记 protected，候选查询和索引删除事务双重拒绝删除，不因 pending 结束、超龄或容量压力失去保护；占用继续计入设置页，不能为满足容量目标静默删除恢复依据。常规保留数量/年龄/容量清理仅作用于无引用的 operation_rollback，活动 pending、工具快照及受管资源恢复点引用保护继续有效。释放原始恢复点需未来独立的生命周期授权，不把现有清理确认当作该授权。本决议落实 §5.6 已有约束，不增加原生工具写入权限；真实系统密钥链、跨设备恢复与平台验收仍待完成。

I54/I55 实施记录（2026-10-18）：配置字段发布器、只读指纹、Application 备份/发布编排及两个 Repository 已按上述合同实现，新增 16 项隔离文件/SQLite/加密测试；完整回归 698 项中 694 通过、4 忽略、0 失败，cargo check、格式和差异检查通过。第二/第三次重算发布后错误、数据库关闭重开、检查点及收据 SQL 故障、密钥链替身失败、规范化目标占用和清理后真实恢复均有断言。未验证本轮真实进程终止、生产工具、系统密钥链、Tauri 和跨平台，不提升 P3/P6/P7/P8/T13/T14 整项状态。证据见[配置重算恢复与原始恢复点保护](验证/2026-10-18-配置重算恢复与原始恢复点保护.txt)。

I56（Provider 直连投影与绑定联合提交，2026-10-18，实施责任：Agent Dock 开发）：新增独立类型化直连审查/切换请求，只携带工具/Provider/模型身份、Provider revision、可空工具绑定 revision、原文件哈希和操作/确认，不接受物理路径、补丁或凭据正文。绑定 revision 的 null 明确表示不存在，Some(0) 表示已有第零版。首轮实现已有单文件和 API Key；文件初始化、多文件认证、OAuth、自定义 Header、从路由/聚合恢复直连及各生产工具兼容性继续分别核实，不能伪装成已支持。

I56 契约增加可缺省的 direct_provider_profiles，按协议和认证类型声明地址、模型、凭据受管路径、明确清除的旧秘密槽位及固定非敏感字段；每条路径必须属于 direct 受管范围，不能重复或互相包含。生产入口同时要求 direct=verified、实际 CLI 唯一版本精确匹配证据版本、当前平台路径和对应 profile；未核实保持 unsupported_version。原生产契约没有 profile，仍不开放写入。内部合成契约只用于真实隔离管线验证，不作为外部证据。

I56 秘密从当前 Provider 密钥链引用读取，引用归属/待恢复凭据/版本/启用状态/协议/模型均核实后，构造无 Debug/Serialize 的内存投影；通用文本补丁仍禁止秘密写入。预览按真实秘密变化计算 changed，输出统一脱敏值，不返回原文件、密钥或秘密单字段指纹。执行持有凭据锁→备份锁→目标锁至终态，复用 I54 每次重算检查点和独立加密恢复点；文件字节和凭据均不进入 Agent Dock 自有明文暂存、pending、快照或导出。工具要求的秘密仅出现在原生目标及其受保护同目录暂存中。

I56 文件核验后在同一 SQLite 事务复核 Provider/工具绑定/凭据引用与版本，更新直连绑定、工具 Provider 模型选择、工具文件快照及历史成功收据，并结束 pending。无变化字节只核验文件和提交绑定，不重写或创建恢复点；失败保留旧绑定和真实文件恢复依据。待恢复操作仅允许原操作明确回滚，历史成功重放只返回收据，不读取新凭据或覆盖后续用户修改；删除 Provider 前也检查 pending 目标引用。原路由 Provider 切换 API 保留原语义，不自动把旧调用升级为原生投影。生产入口本阶段仅允许 Windows；其他平台先保持 unsupported_version，跨平台读写能力不得由内部合成测试推断。回滚成功后重复确认只返回原收据，既不读取密钥也不覆盖后续用户修改；已提交配置不得通过待完成回滚入口撤销。实施与验收结果另行登记。

I56 实施位置：`domain/provider_switch.rs`、`config/provider_projection.rs`、`application/provider_switch_service.rs`、`repository/provider_switch_repository.rs`、`commands/provider_switch.rs` 和 `src/api.ts`，复用既有配置发布/加密备份/显式回滚。19 项新增测试验证真实文件/SQLite 联合提交、秘密脱敏、外部修改重算、收据失败保留恢复、数据库重开回滚、历史重放及跨工具绑定隔离；补查同时修复通用回滚的终态幂等返回。全量 717 项中 713 通过、4 忽略、0 失败，cargo check、前端构建和格式/差异检查通过；保留 12 组既有 dead_code 警告。真实 Tauri/系统密钥链、正式工具/Provider 账号及 macOS/Linux 未验证；正式 profiles、OAuth/自定义 Header、多文件/初始化、原路由恢复直连及前端原生审查入口仍未完成。没有调整现有独立路由或第三方 shadcn/ui，不将内部合成契约当成生产证据。P3/P6/P7/P8/P9/T14 整项均保持未完成；证据见[Provider 直连投影联合提交](验证/2026-10-18-Provider直连投影联合提交.txt)。

I57（原生直连切换前端审查与恢复，2026-10-18，实施责任：Agent Dock 开发）：新增独立 /providers/switch 路由，复用现有第三方 shadcn/ui 与主题令牌，提供工具/Provider/模型选择、脱敏差异、明确确认和真实操作状态。页面通过类型化 API 读取原生文件哈希与工具绑定；只有 not_found 绑定可映射为 null，其他读取错误必须停止。后端返回有效 I56 预览之前不可执行；不以发现结果、可读配置、内部模式或前端推断替代正式投影门禁。改变选择/重新载入即丢弃旧预览和确认。

I57 写入仅发送原预览 selection、一个新操作 UUID 和显式 confirm；用户最终确认后禁用选择/重复提交，原子阶段不提供虚假的强制取消。成功只能依据 committed 收据或权威 operation_status；文件已发布、failed、recovery_required、状态暂不可读或调用异常不能展示为成功。已调用后不复用旧预览自动创建第二次切换；异常状态按原 ID 查询，待恢复列表可在重新启动后显示并明确确认回滚，不重发原生投影。URL 仅携带公开工具/Provider 身份及操作 UUID，便于预填选择和刷新后查原结果；待恢复任务仍以数据库为准，不将 URL 当作任务存在证明。未保存选择接入现有离开/窗口关闭提示，浏览器原生后退的全局拦截范围不扩大为已验证。

I57 正式工具 profiles、精确版本及外部证据门禁不变，产品只能真实展示当前不可用原因，不建立页面替身成功路径。浏览器隔离验证可以替换类型化 API 来验证组件状态，但必须恢复替身、明确该证据不等同于 Tauri/密钥链/生产工具端到端验收；具体实施与结果后补。

I57 实施位置：`src/components/provider-direct-page.tsx`、`src/routes.ts`、`src/components/agent-dock-workspace.tsx`、`providers-page.tsx`、`tools-page.tsx`、`app-sidebar.tsx`。独立懒加载页面已接真实类型化 API，核对选择/差异与凭据脱敏，只有后端 I56 预览和显式确认才可提交；原 ID 状态查询、待恢复列表、明确回滚、重复点击保护、提交后重启提示和草稿回调均已实现。TypeScript/Vite 构建、浏览器隔离组件状态、原 URL 重挂载无重发、键盘/焦点和 390px 浅暗布局验证通过，替身已恢复并重载真实路由。主要主题文字对比度最低浅色 4.742:1、深色 6.939:1（仅列出的配对）；生产 profiles、真实 Tauri/系统密钥链和三平台仍未验证，不把隔离组件结果与 I56 文件测试组合声称端到端已完成。I57 独立验收时核对旧 HashRouter 发现原生后退/前进和任意 hash 导航没有完整草稿阻断，历史 P14“已完成但未验证”过宽，修正为未完成，M16 保持未完成；该路由缺口后续由 I58 补齐，正式工具与桌面验收边界不变。当前无 TypeUI MCP，本轮使用仓库 TypeUI fundamentals 与现有第三方 shadcn/ui。证据见[Provider 直连审查页面](验证/2026-10-18-Provider直连审查页面.txt)。

I58（统一路由草稿守卫，2026-10-18，实施责任：Agent Dock 开发）：将现有 HashRouter 切换为同依赖的 createHashRouter/RouterProvider，保持既有独立路径、懒加载和 API。工作区注册一个 useBlocker，统一处理 PUSH、REPLACE、POP 和用户修改 hash 引发的应用内导航；未保存时先保留原组件/草稿并要求明确丢弃，取消保持原位置，提交中拒绝离开且不取消后端操作。既有同页关闭/工具选择仍使用 leave；确认丢弃后同步清除守卫标志，防止随后 routerNavigate 重复确认。窗口关闭和 beforeunload 继续独立处理，刷新/外部文档跳转使用浏览器原生提示，不宣称可以拦截操作系统强制结束进程。

I58 唯一保留工作区实例的导航例外是直连页自行记录/清除 operationId：必须为 REPLACE、明确携带 record-operation 意图、同路径/锚点且其他查询参数不变；该操作不能丢弃草稿、卸载正在提交的页面或重新发起投影。其余接受后的真实导航重建工作区，重新消费选择/深链接；不把任意 replace 视为安全。Hermes 正文和远程 Skill 安装目录也接入现有 dirty/leave。验收覆盖后退/前进取消与确认、直接 hash、查询变化、侧栏单次确认、忙碌阻断、操作 URL 原位更新及窗口原生提示；实现与结果后补。

I58 实施结果：`src/lib/hash-router.ts`、`src/routes.ts`、`src/components/agent-dock-workspace.tsx`、`provider-direct-page.tsx` 和现有 shadcn/ui `ui/dialog.tsx` 已实现上述合同。对话框由调用方批准卸载，取消丢弃或 Escape 后仍可继续编辑。锁定的 React Router 7.18.4 使用 history.state.idx 计算 POP 距离；原生地址栏/hash 赋值创建的记录缺少 idx，单用 useBlocker 会绕过阻断。Hash history 适配在 Router 监听前补齐新原生 hash 记录的索引与公开随机 key，并订阅 Router 更新，保留已有状态字段；不写入表单或凭据。该依赖内部合同已核对安装源码并经真实浏览器导航验证，升级依赖时必须重验；不保证第三方脚本任意改写历史索引后的语义。HMR/重复初始化会释放旧监听与 Router。

I58 TypeScript/Vite 构建和真实浏览器 Router/组件验证通过：后退/前进取消及确认、直接 hash/查询变化、侧栏单次确认、提交中阻断、无修改不误报、390px 对话框与 Escape、Hermes/Skill 安装草稿、原生刷新提示拒绝、操作 ID 原位登记/清除均有证据。浏览器只替换类型化 API 提供隔离数据，Router/历史/组件使用真实实现；不等同于 Tauri IPC、密钥链或真实工具发布验收。直连页实际键盘焦点为不透明 2px 轮廓/2px 间距，强制配色回到系统 Highlight 3px/3px；浅色 ring 调整到同色系 0.556，实测相邻配对最低 3.764:1。正式工具 profile 门禁和整项验收状态不因前端通过而解除。证据见[统一路由草稿守卫](验证/2026-10-18-统一路由草稿守卫.txt)。

I59（Claude Code Windows 直连契约核实，2026-10-18，实施责任：Agent Dock 开发）：先验证真实已安装 CLI 的精确版本、用户 settings.json 的 env 格式及模型/认证优先级。官方来源采用 code.claude.com 的 settings、env-vars、model-config 与 llm-gateway-rollout；固定夹具只能使用公开的合成凭据，不读取或覆盖现有工具认证文件。原生 CLI 验证限定隔离 CLAUDE_CONFIG_DIR、明确 settings、禁用工具/Hook/会话持久化、回环测试服务；服务仅确认实际请求的地址/模型/认证布尔匹配，不记录 Header、消息或完整子进程输出。该验证不是远程模型调用，也不是委派开发任务。

I59 门禁解除必须同时具备正式编译契约、固定原生格式夹具、真实 CLI 请求匹配、系统密钥链与加密恢复验证、冲突/未知版本失败关闭测试及需求追踪。两个不同 CLI 安装不自动选择，也不能用其中一个版本证据覆盖另一个。未满足时保留原门禁；仅已验证的平台/精确版本/Anthropic Messages API Key 格式可以纳入支持，OAuth、其他协议和其他工具不随之开放。初始化、多配置层覆盖、apiKeyHelper/云厂商后端/自定义认证 Header 冲突必须明确定义，不能通过删除其他用户配置来消除。

I59 适配合同：唯一 PATH 候选的 `--version` 必须精确为 `2.1.220`，平台限定 Windows。用户配置目标为非空绝对 `CLAUDE_CONFIG_DIR/settings.json`，未设置时为 `%USERPROFILE%/.claude/settings.json`；目标及真实父目录必须已存在，不初始化原生配置。仅 Anthropic Messages + API Key 的 Provider 可投影 `env.ANTHROPIC_BASE_URL`、`env.ANTHROPIC_MODEL`、`env.ANTHROPIC_API_KEY`，并将 `env.ANTHROPIC_AUTH_TOKEN` 置为空字符串，以覆盖进程继承的旧 Bearer；删除字段不能实现这一覆盖。该空值只用于原生互斥认证槽位，不表示 Agent Dock 凭据缺失。其他用户字段保留。`apiKeyHelper`、`modelOverrides`、`env.ANTHROPIC_CUSTOM_HEADERS`、`env.CLAUDE_CODE_USE_BEDROCK`、`env.CLAUDE_CODE_USE_VERTEX`、`env.CLAUDE_CODE_USE_FOUNDRY` 或 `env.CLAUDE_CONFIG_DIR` 只要存在就拒绝投影，包括 null、空值和对象；每次合并重算重新检查，返回 `unsupported_version`，不输出字段正文。

I59 生效边界：Agent Dock 提交的是用户配置文件与内部绑定，不声明正在运行的会话已切换；发布结果要求重启工具。原生 `--model`、会话模型选择、项目/本地/受管配置及宿主应用配置可能优先，必须由工具自身按其配置优先级处理；Agent Dock 不扫描或覆盖这些更高层文件，也不宣称控制了全部层级。原生交互 API Key 批准提示保留，未经真实账号与交互验证。隔离 CLI 证据使用用户 settings 自动发现，显式限定 user 设置源、safe-mode 和禁用工具，不覆盖已有用户认证文件；本地服务仅证明读取与请求字段匹配，不证明任何真实 Provider 接受该凭据或模型。

I59 同步补齐旧通用配置入口的实际 CLI 精确版本门禁：发现、读取、预览与发布不能仅凭编译契约的 verified 标记允许未知或重复来源写入；读取与预览返回只读，发布返回 `unsupported_version`。专用凭据投影继续只从后端密钥链读取。对应能力证据齐备后可按工具/平台/版本/认证范围解除门禁，整体阶段 0 与其他未核实能力继续保持未完成；不能以单一工具成功宣称全部 D03/D04/D07/D09 或整项需求已交付。

I59 实施结果：正式 Claude 契约 v2、固定原生 JSON 夹具、互斥/精确版本失败关闭测试、真实 Windows 系统密钥链和生产 ProviderSwitchService 发布均通过。真实 CLI 自动读取同一个已发布文件，实际请求的模型/API Key 匹配且无 Bearer；两个加密恢复点解密为原始字节，数据库/WAL 不含合成 Key，测试专属密钥清理后读回为空。重复 PATH 候选的真实子进程验证读取/预览只读，专用直连及通用发布均拒绝，原文件不变且无 pending。另已显式执行系统凭据往返和 staged/published 子进程无析构退出恢复测试。全量 720 项中 715 通过、5 忽略、0 失败；相关三个 ignored 测试另行显式通过，前端构建通过。门禁仅对以上 Windows/2.1.220/Anthropic Messages API Key/已有配置解除；真实账号、Tauri 桌面、其他版本/平台与完整工具能力仍未验收。实现位置：`contracts/tools/claude_code.toml`、`config/contract.rs`、`config/provider_projection.rs`、`platform/tool_paths.rs`、`application/provider_switch_service.rs`、`application/tool_service.rs`、`tests/claude_direct.rs`、`scripts/verify-claude-native.mjs`。影响 §8/9/17/20.2/23 与需求 P3/P6/P7/P8/P9/P14/T13/T14，逐项状态不提升；依据及边界见[Claude Code 原生直连契约](验证/2026-10-18-ClaudeCode原生直连契约.txt)。

I60（Codex Windows 直连契约核实，2026-10-18，实施责任：Agent Dock 开发）：本机原生可执行文件 `codex-cli 0.162.1` 在隔离 CODEX_HOME 下已实际读取 `config.toml`，选择自定义 `model_providers.agent_dock`，向配置的 base_url 追加 `/responses`，通过 `experimental_bearer_token` 发出匹配 Bearer，得到本地固定 SSE 文本。正式官方页面当前返回 403，Context7 官方文档索引仅作查找线索，不把失败页面或索引片段当作已获取的官方兼容证据。该精确版本的输入/输出依据是已安装原生二进制及固定本地观察夹具；后续版本须另验。

I60 拟接通范围为 Windows/精确 0.162.1/已有用户 config.toml/OpenAI Responses + API Key，复用 I56/I59 密钥链、原子发布、加密恢复与文件/绑定联合事务。只受管顶层 model/model_provider、自定义 agent_dock 的 name/base_url/wire_api/experimental_bearer_token；其他 Provider、注释、权限、MCP 与未知项保留。该原生认证字段只允许由专用后端密钥链入口投影，通用补丁仍拒绝。agent_dock 中 env_key、requires_openai_auth、auth、http_headers、env_http_headers、query_params、supports_websockets 以及顶层 profile 存在时停止，不能删除用户选择来假装兼容。默认身份是新建或用户明确审查的 agent_dock 连接片段，不导入/更改已有 auth.json 或原生登录。CLI/profile/更高层模型选择仍可能覆盖用户配置，不承诺正在运行的会话切换。多 PATH 候选、未知版本与其他协议保持拒写；完整系统凭据/恢复点/重复安装/失败边界及同文件 CLI 联合验证通过后才正式开放，不以本地固定响应当作真实上游验收。

I60 夹具验证发现 TOML 受管值替换会丢失该键前的注释和行尾注释，与 §8/9 的保留要求冲突。结论是在现有 writer 中原位替换 Item，保留键格式和旧 Value 装饰；值相同时保留原字节表示。不是放宽验收或删除注释断言。新夹具将首个受管键设为带引号和行尾注释的 model，覆盖既有测试只检查未受管键注释的缺口。

I60 实施结果：正式 Codex 契约 v2 和两项普通测试、一个显式系统凭据/原生 CLI 集成测试已落地。互斥字段的 24 种存在变体在创建 pending 前拒绝；新增 agent_dock 表、其他 Provider/注释/权限/未知项保留、脱敏、精确版本/协议拒绝和历史收据重放通过。通用非敏感补丁不得删除固定连接字段或改成契约以外的值，防止绕过 wire_api/model_provider 的声明。有效 OpenAI 签名的本机二进制 0.162.1 在同一生产发布文件上自动发现配置，实际 `/v1/responses` 模型/Bearer 匹配；继承的旧合成 OPENAI_API_KEY 和隔离 auth.json 不影响专用凭据，auth.json 原文保持不变。真实系统密钥链、两个恢复点解密/原文核对、DB/WAL 不含合成 Key、专属密钥清理及重复安装拒写均通过。全量 723 项中 717 通过、6 忽略、0 失败；本次 Codex 和既有 Claude 的显式原生联合测试另行通过。只开放本节限定的 Windows/精确版本直连子范围，官方页面 403、真实上游账号、完整 Tauri 和其他平台仍未验证。实现位置：`contracts/tools/codex.toml`、`config/writer.rs`、`tests/codex_direct.rs`、`tests/tool_reader.rs`、`tests/provider_switch.rs`、`scripts/verify-codex-native.mjs`，影响 §8/9/17/20.2/22.7 及需求 P3/P6/P7/P8/P9/P14/T13/T14；见[Codex 原生直连契约](验证/2026-10-18-Codex原生直连契约.txt)。

I61（Gemini CLI 原生环境文件与读取基础，2026-10-18，实施责任：Agent Dock 开发）：隔离安装官方 npm `@google/gemini-cli@0.64.0`，不更改工程依赖、用户 PATH 或现有认证文件。Windows 原生观察确认 `GEMINI_CLI_HOME` 是 home 根，用户环境文件位于其下 `.gemini/.env`；未指定时使用用户主目录下 `.gemini/.env`。原生入口的重启内存配置另有不同路径，不据此推断用户配置位置。`settings.json` 中 selectedType/enforcedType、文件信任与项目 `.env` 发现会影响生效；进程继承同名变量优先于环境文件，项目 `.gemini/.env` 优先于用户文件。固定回环服务观察了 API Key 模式的 `/v1beta/models/{model}:streamGenerateContent` 与 `x-goog-api-key`，继承和项目覆盖各实际匹配，强制认证冲突退出 41 且无上游请求。不调用远程模型，不返回工具调用或保留请求正文。来源为官方 authentication/reference configuration 页面、精确 npm 包及实际 CLI 观察。

I61 本次编码范围是已有用户 `.env` 的只读发现/受管字段脱敏，以及可供后续发布链复用的 dotenv reader/writer；不把单文件修改宣布为完整 Gemini Provider 切换。正式契约升级 v2，只声明 Windows 读取路径和 `GEMINI_API_KEY`（secret）、`GOOGLE_GEMINI_BASE_URL`、`GEMINI_MODEL`；direct/routing 继续 unverified，初始化、伴随 settings 的认证协调与多文件发布、实际安装归属、密钥链到原生 CLI 联合验证尚待完成。UI 沿用只读与 unsupported_version 门禁，不能借用通用写入入口绕过。

I61 dotenv 格式合同：UTF-8，允许初始 BOM、LF/CRLF、空行、注释、export 前缀、ASCII 字母/数字/下划线/点/连字符键、等号赋值及单行单/双/反引号；双引号只按原生 dotenv 展开反斜线 n/r，不执行 shell 或变量插值。拒绝控制字符（行结束和制表除外）、裸 CR、多行引号、非赋值正文、冒号赋值和忽略大小写重复键，错误不携带正文。受管路径只能一层；所有未知行、BOM、换行、键前后空格、export、独立和行尾注释保持，语义相同保留原字节；删除仅移除赋值，保留该行注释。新增字段使用原换行，必要时补分隔换行；混合 LF/CRLF 原行各自保持。字符串只能用原生可无损表示的引号或裸值写入，无法无损表达时拒绝；不得擅自按 shell 转义。缺失与空值指纹不同，秘密比较仍用进程内指纹，预览仍脱敏；格式支持不授予外部写权限。实施结果与验证证据见下文。

I61 错误边界：非 UTF-8 返回 parse_failed，超出所声明语法（含重复键）返回 unsupported_format，受管路径/不可表达目标值返回 invalid_input，投影键大小写与已有键冲突返回 conflict；均不返回正文。读取仅描述用户文件中的精确键，不把缺少该键解读为原生进程无凭据或无其他配置来源。原生多层认证仍不从这份单文件快照推断。

I61 实施结果：`config/dotenv.rs`、正式只读契约 v2、`platform/tool_paths.rs`、既有 reader/writer/contract、`tests/gemini_config.rs`、固定原生环境夹具和 `verify-gemini-native.mjs` 已落地。完整回归 734 项中 727 通过、7 忽略、0 失败；最终 Unicode 裸值空白与错误分类调整后，10 项 dotenv 定向测试通过。隔离内部发布的两个 ADBK 恢复点均解密为原字节；正式 Application 子进程只读发现/脱敏/拒写和原生 CLI 四阶段观察显式通过，最终目录 `gemini-native-OdiEBw`。`cargo check --offline`、格式、脚本语法和差异检查通过；77 项编号无遗漏/重复，14 项已完成但未验证、63 项未完成，未提升整项状态。影响 §8/9/17/20.2/22.7 及需求 P3/P6/P7/P8/P9/P14/T13/T14；尚未具备正式 Gemini 多文件认证切换、系统密钥链联合发布、真实账号/Tauri/跨平台证据。详见 [Gemini 环境文件与原生优先级](验证/2026-10-18-Gemini环境文件与原生优先级.txt)。

I62（CLI 启动入口归属与版本进程生命周期，2026-10-18，实施责任：Agent Dock 开发）：Windows 发现仅按固定 `.exe`/`.cmd` 入口，不把 npm 同目录生成的 POSIX 无扩展名脚本和 PowerShell `.ps1` 当作独立 Windows 可执行候选；macOS/Linux 则仅按原生无扩展名入口，不把 Windows 文件名当作安装。仅扫描绝对 PATH 目录，不执行空项或相对目录；合法文件符号链接可跟随到普通文件，以 canonical 目标标识去重，保留原入口执行语义。同一目标的目录/链接别名不算重复；不同目标即使版本相同仍报告 duplicate，工具契约门禁不自动选择，明确选择只用于只读版本检查。该调整不安装/升级/删除 CLI，不修改用户 PATH，也不改变精确版本和能力门禁。

I62 版本命令仍为显式固定 `--version` 参数，拒绝 shell 文本拼接，stdout/stderr 各限 1 MiB，生产预算 30 秒。Windows npm `.cmd` 会转起 Node，不能仅 kill 父进程后无期限 join 输出线程；用启用 KILL_ON_JOB_CLOSE 的私有 Windows Job 管理本次进程及后代，使用 CREATE_SUSPENDED/CREATE_NO_WINDOW 挂起且隐藏启动，绑定 Job 后按持有的进程 ID 查找唯一初始线程，再恢复执行；避免先运行再绑定时后代逃逸。初始线程缺失/不唯一、绑定或恢复失败均终止仍挂起的进程并失败关闭。所有退出/超时分支先释放 Job 再收集输出。无法创建/配置/绑定 Job 时失败关闭，不继续执行探测或信任未完整读取的版本。跨平台候选名规则按目标编译；Unix 子进程组超时回收仍须单独实现/验证，不能由 Windows Job 证据推断。真实 npm 三类 wrapper 的单安装、第二独立 wrapper 的重复安装、选中候选只读探测、配置仍拒写及子进程超时应以隔离实际包/进程验证后记录，不以模拟版本输出替代 Gemini 原生版本证据。影响 §20.2/22.12 及需求 T6/T8、P3/P6/P9/T14。

I62 展示合同修订（§22.13.2）：旧 CliView 仅返回路径哈希，无法让用户核对重复安装。现允许后端发现的候选返回 `display_path` 和 `launcher_kind`，仅在本机界面展示，不保存到日志、导出或前端持久化；执行输入仍是 opaque ID，后端每次重新发现核对，不接受展示字符串作为命令或目标。入口扩展名不证明 npm/原生安装渠道，未知渠道和最新版本继续显示待核实。设置独立路由复用真实第三方 shadcn/ui Card/Badge/Button 与主题令牌，路径可换行，重复候选可键盘选检，忙碌时禁用，选择不解除配置写入门禁。

I62 实施结果：`domain/cli.rs`、`platform/cli.rs`、`tests/cli_contract.rs`、`tests/gemini_config.rs`、`src/api.ts`、`src/components/cli-discovery-panel.tsx` 与原生观察脚本已落地。完整回归 736 项中 728 通过、8 忽略；最终挂起启动与展示字段调整后 CLI 定向 8 通过、1 忽略，相关 ignored 原生链随后显式通过。最终测试二进制 `tauri_app_lib-b4b8232c5c39a9e6.exe` 的 Gemini 联合目录 `gemini-native-BlIg5K`：唯一入口 0.64.0、重复入口门禁、挂起绑定前不执行、超时/父退出后代回收均通过；Claude `claude-native-IOGsNJ` 与 Codex `codex-native-hm7GkA` 的真实系统密钥链/生产投影/原生读取回归通过。后端检查、格式、脚本语法、前端构建和差异检查通过；深浅色 1100/390px 的真实组件夹具无横向溢出、文字最低对比度 4.74/6.94、按钮最小 44px，键盘回调与 busy 状态通过。界面夹具不替代 Tauri IPC；真实账号、完整桌面和 macOS/Linux 生命周期未验证，Gemini 多文件认证切换及 CLI 安装/升级仍未完成。证据见[CLI 入口归属与进程回收](验证/2026-10-18-CLI入口归属与进程回收.txt)。

I63（多文件受管配置发布基础，2026-10-18，实施责任：Agent Dock 开发）：Gemini 的用户环境和认证选择属于两个文件，不能串行调用单文件发布器后声称整体满足发布前失败不改目标。新增内部 1～8 目标投影发布核心，仅处理已有普通文件、全组原文/目标总预算 64 MiB；原单文件入口也委托这一核心，保留无变化时不新建恢复点的合同，避免维护两套发布算法。复用 reader 的秘密指纹、TargetLock 和 FilePublishPlan；调用方先按规范化身份取得全部目标锁，首次及每次安全重算先持久化全组计划/加密恢复点，再为全部变化文件创建并 fsync 私有临时文件。全部准备完成且全部目标仍匹配本代原始哈希后才进入逐文件原子发布；不宣称多个路径可在文件系统上同时原子可见。单个文件未发布的失败不等于本组未发布，结果明确携带已知发布文件索引及可能发布但未确认的索引。发布回调/最终复核失败也保留已发布事实；一旦有文件已发布或结果不确定，禁止按新内容重新投影，进入原操作恢复。

I63 重算与恢复合同：最多三代投影，外部仅改变非受管字段时可在任何文件尚未发布且临时项能严格核验清理后重新读取全组；每一代都比较首次受管指纹（含秘密与认证保护字段）。受管冲突、未知发布结果、清理失败或第三代再次变化均停止，不覆盖外部新内容。Repository 用同一事务核对完整路径集合、操作/代次/未发布状态和已登记恢复点后更新全组哈希，原始恢复点不替换，旧回滚密文保留索引。原 rollback_pending 按全部目标持锁、先验证并准备所有恢复文件再逐个恢复，不能把未变化文件计为实际发布。尚未替换目标的已核验正向暂存和已恢复目标的已核验回滚暂存可清理；回滚准备/部分恢复后中断时，只复用同操作路径且权限/哈希匹配原文的私有临时文件，未知或不完整项保留待恢复。初始化/缺失文件不由该组投影器隐式创建。该内部基础不接收前端路径/正文，不授予 Gemini 正式写入资格；认证协调、生产多文件编排及系统密钥链/原生联合验证仍按后续实现核实。影响 §9/20.2/22.8 与 P3/P6/P8/P9/T14，实施结果必须独立留证。

I63 实施结果：`config/writer/group.rs` 已实现全组读取/秘密指纹、准备后全量复核、逐文件发布事实、三代安全重算与总大小预算；既有 `writer::publish_config_projection` 复用该核心，单文件 API 与无变化语义保持。`config_operation_repository.rs` 的完整文件集合重算在同一事务内更新；`application/tool_service.rs` 补齐正向暂存清理、回滚准备复用及部分回滚后的再次恢复。新增 `tests/config_group.rs` 的 16 项真实文件/SQLite/ADBK 测试随完整 752 项回归通过（744 通过、8 忽略、0 失败，86.47 秒）；后端检查、格式和差异检查通过。最终同一二进制的 Claude `claude-native-bThJKJ`、Codex `codex-native-puGUJk` 系统密钥链/正式生产投影/原生读取回归通过；新多文件组合只在内部合成契约与密钥链替身下验证，不能据此开放 Gemini。未执行真实进程中断、Tauri、多文件系统密钥链或 macOS/Linux 验收。生产检查有 12 条既有及 2 条尚待多文件 Application 消费的发布事实字段 dead_code 提示，不以忽略警告掩盖尚未接线。详见[多文件配置准备发布与恢复](验证/2026-10-18-多文件配置准备发布与恢复.txt)。

I64（Gemini 正式双文件直连，2026-10-18，实施责任：Agent Dock 开发）：沿用 I61 的 Windows/0.64.0 用户目录作用域，仅支持 Gemini Native + API Key、已有 `.gemini/.env` 与同目录 `settings.json`，不创建缺失文件。编译期伴随文件声明固定 `gemini_cli.auth_settings`，认证投影仅设置 `security.auth.selectedType=gemini-api-key`；原选择仅接受缺失或原生已知认证枚举，`enforcedType` 仅接受缺失或 `gemini-api-key`，`useExternal` 仅接受缺失或布尔 false；未知值、非字符串及冲突强制认证均拒绝，不删除用户约束。settings 限严格 JSON 对象，拒绝注释、尾逗号及任意层重复键；其他 JSON 值语义保留，格式可重排。三个认证字段均参与重算指纹，未知认证正文不进入差异/错误。系统/项目设置和继承环境优先级继续遵循 I61，不保证用户配置覆盖更高层或已运行进程，界面明确重启及作用域。

I64 请求/提交合同：预览返回伴随文件的稳定 path ID、哈希与受管差异；确认执行必须原样携带全部伴随哈希，无伴随工具拒绝额外前置条件。新增可选集合省略空值以保持历史单文件请求摘要。凭据锁→备份锁→按规范化身份排序取得全部目标锁并持有到终态；复用 I63 全组准备/最多三代重算，逐文件保存首写及本代回滚 ADBK 恢复点。完整文件收据集合、每份首写索引、全部快照和 Provider 绑定在同一 SQLite 事务核验提交；遗漏、多余或伪造收据拒绝。部分发布/不确定发布/数据库失败保留原操作恢复，不能重试另一份新选择。通用单文件补丁入口对伴随契约保持只读并引导专用切换。生产能力仅在正式服务、真实系统密钥链和原生 CLI 读取同一发布文件的联合证据通过后开放；本节是实施合同，不代表已完成。影响 §8/9/17/20.2/22.7 及 P3/P6/P7/P8/P9/P14/T13/T14。

I64 认证边界补充：精确包代码中的六个选择值为 `oauth-personal`、`gemini-api-key`、`vertex-ai`、`cloud-shell`、`compute-default-credentials`、`gateway`。`useExternal` 仅允许缺失或布尔 false，连同 selectedType/enforcedType 一并参与完整指纹。用户 .env 包含 `GEMINI_API_KEY_AUTH_MECHANISM`、`GEMINI_CLI_CUSTOM_HEADERS`、`GOOGLE_GENAI_API_VERSION`、`GOOGLE_GENAI_USE_GCA` 或 `GOOGLE_GENAI_USE_VERTEXAI` 时拒绝，不能静默带入其他 Header/协议/后端覆盖；继承环境和系统/项目优先级仍以用户作用域提示限定。

I64 实施结果：正式 Gemini 契约 v3、`config/gemini_auth.rs`、既有 ProviderSwitchService 和 ProviderSwitchRepository、类型化 API 与独立 `/providers/switch` 已接通。所有直连工具共用 I63，伴随只借用格式/受管字段，无伪造工具契约或第二套发布算法。13 项新增普通测试与全量 766 项通过（757 通过、9 忽略、0 失败，87.38 秒）；其中第二快照 SQL 失败后旧绑定/全部快照回撤、重开数据库恢复、完整收据拒绝和无变化首写点复用通过。`cargo check --offline`（12 条既有提示）、格式/差异检查、前端构建和脚本语法检查通过。最终二进制在 `gemini-native-S5YvUL` 用真实系统密钥链、正式预览/执行发布两个用户文件；四份 ADBK 解密原文匹配，两个快照/绑定提交、DB/WAL 无随机测试 Key、专属密钥清理确认。原生 CLI 随后自动读取同一发布文件，实际 `/v1beta/models/gemini-2.5-flash:streamGenerateContent` 模型/API Key 匹配，无 Bearer；重复来源、旧优先级与认证冲突观察通过。共用管线的 Claude `claude-native-Bm9Is4`、Codex `codex-native-fuwzvy` 原生联合回归通过。深浅色 1100/390px 的真实组件回调夹具、对比度/焦点/双文件哈希原样提交通过，不等于 Tauri IPC。仅本节限定的 Windows/精确版本/API Key/已有双文件子范围解除门禁；缺失初始化、OAuth/路由、真实上游账号、双文件真实进程强退、完整桌面和跨平台仍未完成或未验证，77 项整项状态不提升。详见[Gemini 双文件原生直连](验证/2026-10-18-Gemini双文件原生直连.txt)。

I65（验收数量文字差异，2026-10-18，已决）：最新开发目标已明确为“全部 77 项稳定需求编号”，与需求 §9.2、goal.md 和交付表一致；早期“78 项”的数量文字差异关闭。不补造或重编号，历史验证记录保留当时表述；编号集合一致不代表各项验收通过。

I66（Claude Code 原生会话首批合同，2026-10-18，实施责任：Agent Dock 开发）：在 Windows 本机、唯一 CLI 安装且精确版本 2.1.220 下，读取 `{claude_config_dir}/projects/<项目编码>/<UUID>.jsonl` 主会话。路径根复用 CLAUDE_CONFIG_DIR／默认用户 .claude 的 Platform 解析，不改变 Agent Dock 固定 config 主存储。发现只读取文件元数据、不读取正文；源文件以含规范化根的完整路径 SHA-256 形成不透明 ID（Windows 转小写），索引时重新发现核实归属，不接受任意前端路径。拒绝链接、reparse point、越界和非普通文件，子 Agent、远程／WSL 及其他版本暂不开放。

原生消息必须匹配文件 UUID、version=2.1.220、message.role 和 user／assistant 信封；queue-operation、last-prompt 等未知事件保留为系统元数据，不猜测步骤／失败／用量。按原生 content block 展开 text、thinking、tool_use、tool_result、image，未知 block 保留原始结构；保留 uuid／parentUuid／tool_use_id 关联，不把父消息 ID 猜成轮次。assistant message.id 为用量语义去重键，一份原始消息只投递一次 usage；重复片段或更正不增加请求次数，未知指标为 null。cwd 存本机目录，目录筛选另用稳定摘要，项目仅在已登记目录精确相符时关联；标题取首条用户正文，不以末条覆盖。恢复仅生成已核实 --resume 参数预览、不执行命令，实际安装版本仍必须精确匹配。

复用现有消息／用量／游标同事务，单文件100MiB、单行10MiB、每批最多1000个展开事件，原始行不可拆批；半行最多64KiB并等待补齐。扫描文件使用有界受保护句柄读取，文件变化停止或下批重算，截断／已消费内容变化重新索引。空增量也须提交操作终态；有效前缀与错误字节偏移一起落库。原生日志入库前复用受管凭据及认证语法检查，命中时拒绝该行且不保存正文；凭据不可用不绕过，未知自由内容并不保证任意秘密可识别。原文件始终只读；原始日志不复制到 config/sessions，不把通用 JSONL 夹具当原生证据。真实 CLI 隔离日志、生产发现／索引／搜索／详情／用量／导出／恢复预览及错误、追加、截断、去重边界分别记录证据；Codex、Gemini 与其他块类型的真实覆盖另验收，整项 S1～S8/U1 不由此自动完成。

I66 实施结果：正式 Claude 契约 v3、`platform/sessions.rs`、`domain/session/claude.rs` 和现有 SessionIndexService/SessionService/Repository 已接通，原通用猜字段解析器仅供测试。`0008_add_session_directory_identity.sql` 迁移至v8，备份/恢复版本同步，源消息幂等与用量更正保持同批事务。13项新增普通测试随780项回归通过（770通过、10忽略、0失败），实际唯一CLI的隔离原生日志通过生产发现/索引/搜索/详情/用量/导出/恢复预览联合测试：9事件、2请求、输入6/输出2；重复安装拒绝索引/恢复。后端检查、前端构建及独立路由真实组件观察通过；TypeUI MCP当前无可调用工具，使用本地typeui-fundamentals规范与已有第三方shadcn/ui。直连联合回归曾有一次ReplaceFileW未确认/PermissionDenied，目标原文、recovery_required和暂存现场保留，原因未定位；全新隔离目录独立重验通过，不将其作为前次恢复证据。仅本节Windows/精确版本/主会话只读子范围开放；Codex/Gemini、子Agent、原生图片/成功工具结果、真实交互恢复、Tauri/真实账号/跨平台仍未完成或未验证，77项整项状态不提升。详见[Claude Code 原生会话](验证/2026-10-18-ClaudeCode原生会话.txt)。

I67（Codex 原生主会话合同，2026-10-18，实施责任：Agent Dock 开发）：Windows 本机、唯一CLI精确0.162.1，发现 `{codex_home}/sessions/YYYY/MM/DD/rollout-<本地时间>-<UUID>.jsonl`。根复用已有CODEX_HOME解析；原生日志只读，来源用包含规范化根的路径摘要，拒绝任意前端路径、链接、硬链接和网络卷。其他平台、归档目录和子Agent继续待核实；单文件/发现预算及凭据检查复用I66。

以 session_meta 的 session_id/id、cli_version、thread_source=user 和绝对cwd核实来源；完整行必须有timestamp、ordinal及对象payload。状态解析器保留原生turn_context的明确turn_id和请求模型；每次增量回放已提交前缀恢复解析上下文，不依赖进程内缓存。response_item按文本/思考/工具/图片块展示，事件副本保留为system，不再重复展示正文。标题仅取明确用户输入，工程说明等上下文不得冒充会话标题；未知结构保留且不推断执行成功。

用量只取 token_usage_record.usage，按会话+response_id去重/更正；忽略其turn/thread累计数和event_msg.token_count计费。原生探测证实缓存细分与总输入同时持久化，输入按总输入减cached_input_tokens归一化，output包含推理不重复累加；cache_write_input_tokens非零的费用口径尚未核实，拒绝该用量行，不伪造可计费值。模型只取同轮上下文的请求模型，实际模型/Provider及请求耗时缺失时保留未知；task_complete是轮次结果，不默认归属每个上游响应。未知格式、错版本/来源/轮次、凭据命中或损坏JSON保留有效前缀和错误偏移。恢复仅预览已核实 `codex resume <UUID>`，复制时提示相同CODEX_HOME，不执行真实交互恢复。真实CLI、生产服务、增量/批次/重扫、去重和失败边界分别验证；不改变77项整项验收状态。

I67 实施结果：正式 Codex 契约 v3、`domain/session/codex.rs`、Platform 原生发现及共享索引/恢复服务已接通；未新增依赖或数据库迁移。10项新增普通测试随791项完整回归通过（780通过、11忽略、0失败，98.55秒），最终定向10项再次通过。实际唯一0.162.1 CLI在独立CODEX_HOME生成并非交互恢复同一主会话，生产服务联合验证28原始行/30事件、2请求、普通输入12/缓存读8/输出6，正文和计费均无事件副本重复；重复安装拒绝索引与恢复。共用Claude原生会话链回归通过，Codex原有直连真实系统密钥链/加密恢复点回归另行通过；会话阶段为空凭据库存，不混作真实凭据读取证据。后端检查、前端构建、格式/脚本检查通过；独立 /sessions 和详情路由复用第三方shadcn/ui，修复窄屏卡片徽标挤出及长路径折行，390/1100px深浅色真实组件回调夹具检查通过。TypeUI MCP当前无可调用工具，沿用本地typeui-fundamentals；浏览器回调替身不替代Tauri IPC。仅本节Windows/精确版本/主会话只读子范围开放；Gemini原生会话、归档/子Agent、原生图片/工具结果、完整轮次、交互恢复、真实账号/桌面与跨平台仍未完成或未验证，77项整项状态不提升。详见[Codex 原生会话](验证/2026-10-18-Codex原生会话.txt)。

I68（Gemini CLI 原生主会话合同，2026-10-18，实施责任：Agent Dock 开发）：Windows 本机、唯一实际CLI精确0.64.0，读取 `{gemini_home}/.gemini/tmp/<项目slug>/chats/session-<UTC分钟>[-碰撞序号]-<UUID前8位>.jsonl`。以精确npm包的ChatRecordingService、项目存储和会话文档以及隔离回环CLI日志为依据；不套用旧版JSON快照。发现仅枚举固定层级元数据，拒绝链接/硬链接/非本机卷，来源仍为不透明完整路径摘要；完整UUID在索引/恢复时从严格首记录核实，必须匹配文件名短ID及kind=main。原生日志无版本字段，资格由实际安装版本加严格格式合同核实，不宣称能证明任意历史日志的生成版本。项目目录来自同slug下受保护有界读取的.project_root；该标记保存规范化小写路径，projectHash由原始大小写路径计算，两者不能直接比较哈希；保留原始projectHash，不猜测同哈希即项目关联。提交前重新核对标记哈希，变更停止；不跟随标记读取项目内容。

I68 状态与用量合同：每次增量回放完整已提交前缀，消息id重复为替换，$patch的content/toolCalls.result、updates、removeIds、orderIds按精确包累积器应用，$rewindTo从指定消息起移除（未知目标清空可见消息）。消息视图更新/删除/顺序与原始记录审计事件、用量及游标同批事务；只更新索引，不修改源日志，不删除历史用量/去重依据。$patch未知变更控制拒绝；$set未知纯元数据只保留审计、不声明应用，未知普通事件保留system；上下文/命令不作为真实用户标题。原生thoughts与恢复后content中的thought副本合并为一份，文本/工具/结果/图片按结构保留，缺少完整轮次/请求结果时不推断。单文件100MiB、单行10MiB、每批最多1000展开事件且不拆行，解析状态限制20000消息/规范序列化正文64MiB（不是进程峰值内存承诺），删除/顺序控制列表分别限制4MiB/100000 ID，超限停止并保留有效前缀。以gemini消息id形成会话内响应身份，重复记录/补丁不重复计费；input包含缓存，普通输入=input-cached，输出=output+thoughts，total按原生完整分项核对，非零tool口径须另有依据再开放。缺失计量、实际上游模型/Provider/成功/耗时保留未知；持久化model仅作为请求模型。恢复仅生成gemini --resume UUID与已核实项目目录预览，并以隔离非交互恢复观察追加；交互TUI、Tauri、真实账号和跨平台分别验收，不改变77项整项状态。

I68 实施结果：正式Gemini契约v4、`domain/session/gemini.rs`、Platform原生发现及共享索引/恢复服务已接通；未新增依赖或数据库迁移。13项新增普通测试随805项完整回归通过（793通过、12忽略、0失败，102.50秒），后续error:null不推断失败修正及三种结果结构补测后13项定向再次通过。最终唯一0.64.0原生CLI以同UUID非交互恢复并追加同一日志，正式发现/索引/搜索/用量/Markdown/恢复预览链验证14原始记录、21事件、2请求、普通输入12/缓存8/输出10、导出9025字节；重复安装拒绝索引及恢复。脚本严格识别并单独记录精确包ProjectRegistry.save的EPERM/EBUSY有界重试通知，其他输出仍严格核对，不将原生提示归因为Agent Dock发布器修复。Gemini直连真实系统密钥链与Claude/Codex会话共用链回归另通过；会话阶段空凭据库存不等于真实凭据读取证据。前端沿用第三方shadcn/ui及独立/sessions路由，修复长目录选中后fieldset撑宽被卡片裁切的问题；390/1100px深浅色逐控件边界、对比度、目录键盘选择及恢复busy/单次回调检查通过（API/剪贴板替身，不替代Tauri），TypeUI MCP当前无可调用入口，使用本地typeui-fundamentals。只开放本节Windows/精确版本/主会话只读子范围；旧JSON、归档/子Agent、原生工具/图片、非零tool计量、完整轮次、真实交互/Tauri/账号/跨平台仍未完成或未验证，77项整项状态不提升。证据及组件观察结果见[Gemini 原生会话](验证/2026-10-18-Gemini原生会话.txt)。

I69（CLI最新版本只读查询合同，2026-10-18，实施责任：Agent Dock 开发，T6/T8）：现有cli_list/cli_check_update继续只读本机。新增主窗口cli_check_latest接受UUID v4 operationId与原CliQuery；仍用固定PATH候选/--version获取当前版本，重复来源未显式选择时不执行；随后仅向registry.npmjs.org的固定@anthropic-ai/claude-code、@openai/codex、@google/gemini-cli的/latest读取npm latest标签。来源已由此前精确npm包及本轮三个真实HTTP 200/name/version响应核实；npm latest不等同所有原生安装渠道的stable，也不改变工具契约verified_versions或安装/升级权限。无认证、无代理、无重定向、无自动重试，DNS仅接受公共地址并固定解析，响应严格JSON/精确name/最长64字节的稳定SemVer版本，256KiB上限，非200/压缩/错误类型拒绝，不返回远端正文或地址异常。复用锁定semver 1.0.28解析和cmp_precedence比较，拒绝预发布推定升级，构建元数据可接受但不影响优先级。每工具失败独立，保留本机结果和固定来源/查询时间，取消则整批不返回新结果；当前缺失/预发布/重复归属不明确时不推定可升级。查询只在内存，单批租约、最长120秒及可取消；当前版本探测在取消时回收Windows Job后代。新增cli_cancel_check按原ID取消活动查询，无活动明确返回false；取消早于登记时不假报已取消。页面使用已有第三方shadcn/ui展示来源、渠道、时间、差异状态、进度文案与取消；不执行包下载、脚本、安装、升级或配置写入。Windows原生进程回收与公共HTTP分别验收，其他平台生命周期及真实Tauri仍待验证。

I69 实施结果：`application/cli_release_service.rs`、`domain/cli.rs`、`platform/cli.rs`、主窗口命令、类型化API及既有独立 `/settings` 已接通。新增8项服务普通测试、1项取消前拒启动测试和1项显式公网测试；815项完整回归802通过、13忽略、0失败，最终改用semver后服务定向8通过、1忽略。正式生产服务经真实公共DNS/TLS查询三个来源，得到Claude Code 2.1.302、Codex 0.163.0、Gemini CLI 0.64.0；隔离PATH内Gemini当前0.64.0、唯一候选、up_to_date，另外两工具not_installed。首次公网验证因Node运行目录附带其他CLI而未满足“未安装”断言，改为隔离Node入口后通过。Gemini共用原生直连、真实系统密钥链/四份密文恢复点及Windows Job超时/取消/父进程退出回收另行通过。页面来源/时间/逐项错误/取消与重试状态、390/1100px深浅色及键盘焦点均有组件证据；浏览器使用API替身，不代替真实Tauri。T6/T8整项状态不提升；安装升级、原生安装渠道身份、其他工具/平台生命周期仍待完成或验证。证据见[CLI最新版本查询](验证/2026-10-18-CLI最新版本查询.txt)。

I70（CLI官方安装载荷准备，2026-10-18，实施责任：Agent Dock开发，D13/T7）：CLI安装/升级仍需完成渠道身份、激活和旧版本恢复；先实现不可执行的内部载荷准备管线，不注册安装IPC，不把载荷ready称为已安装。Windows x86_64 Codex采用官方GitHub openai/codex稳定release的三个固定原始exe：codex、codex-command-runner、codex-windows-sandbox-setup；元数据必须非draft/非prerelease、tag/name稳定SemVer一致、唯一精确资产名/固定下载路径、sha256摘要及大小齐全。不接受用户URL、命令或npm脚本。release JSON限2MiB，单资产384MiB，三项合计512MiB；开发核实0.163.0的三个原始exe分别341270320/8217904/17700144字节，不能复用原64MiB资源归档预算。

载荷只放固定config/cli/staging/<operation UUID v4>/，SQLite operations(cli/app)在文件创建前登记不可变版本/来源/哈希/大小清单与准备进度，正文不入库。不修改PATH、现有CLI、工具认证或用户配置，不执行下载文件。下载请求无认证/代理/自动重试，逐跳校验HTTPS和固定github.com→release-assets.githubusercontent.com来源、公共DNS并固定解析；至多三跳，临时签名查询串不持久化或回显。流式有界写入私有同目录临时文件并计算SHA256、fsync、读回后原子不覆盖发布；固定暂存目录总预算2GiB/256文件，包含未登记残留，不自动清理。下载/错误/取消保留暂存与原操作；已完整发布的文件可复核复用，半文件或异物停止恢复，不截断重下载。总下载预算10分钟，进度与取消通过operations，原子发布段不可强制中断。启动把中断准备标recovery_required；仅全部资产实际核实后记artifacts_ready，数据库提交失败保留文件与清单。官方HTTPS与同源摘要属于来源完整性证据，不等同独立发布者签名证明；完整安装/升级开放前仍须核实原生运行、辅助程序布局、渠道冲突和激活回滚。

I70 实施结果：新增 `domain/cli_artifact.rs`、`application/cli_artifact_service.rs`、`repository/cli_artifact_repository.rs`、`platform/cli_artifact.rs`、`tests/cli_artifact.rs` 及 `scripts/verify-cli-artifact.mjs`，复用operations与FilePublishPlan，启动登记中断恢复。10项普通验证通过，随826项完整回归812通过、14忽略、0失败；两轮暴露的已发布目标仍建暂存、声明长度被正文size_hint掩盖均已修正。正式公网完整三件套测试未通过：主二进制在180秒HTTP期限内只取得约4.5MB，最终upstream_timeout；只读核实原操作/部分临时文件保留、recovery_required且artifactsReady=false，未创建生效目录或执行载荷。HTTP连接5秒、单请求180秒、可取消阶段总预算600秒；不能把该负向证据改写成全载荷成功。完整三件套哈希/发布、原生运行、渠道识别、激活/旧版本恢复、批量执行及IPC/UI仍须继续完成或验证。未新增前端或安装权限，T7状态维持未完成，详见[CLI官方载荷准备](验证/2026-10-18-CLI官方载荷准备.txt)。

I71（CLI原操作有界续传，2026-10-18，实施责任：Agent Dock开发，D13/T7）：修订I70“半文件停止恢复”边界，仅Windows x86_64内部准备管线允许沿原operation UUID、原不可变release清单恢复。只打开该操作确定性临时路径的普通单链接私有文件；Windows句柄禁止其他写入/删除，重新读取全部现有字节恢复增量摘要与真实偏移，超过官方大小、权限/身份异常立即停止，不截断、不删除、不覆盖。部分前缀尚未获得官方真实性证明，只有最终整文件SHA256匹配才允许发布；完整临时文件也须重读校验后补发布。容量预算计已有暂存加剩余新增字节/条目，未知残留仍完整计入。

偏移大于零且小于资产大小时，每次从原固定官方URL重新获取受控跳转并携带单一Range: bytes=<offset>-；不持久化签名URL，不使用未核实的ETag/If-Range语义，不自动重试。仅接受206、唯一且精确的Content-Range: bytes <offset>-<size-1>/<size>、唯一Content-Length等于剩余大小、identity及既有二进制类型。200、416、错误范围/总大小、压缩及截断均失败并保留原操作/现场；追加后校验失败亦不发布。不信任数据库旧进度作为偏移，恢复时从磁盘重新计算进度；取消、180秒请求/600秒可取消预算和不可中断发布规则沿用I70。回环HTTP夹具验证续传协议及失败边界，正式公网另行核实，不能把夹具或部分续传视为完整官方三件套安装成功；安装激活和IPC仍未开放。

I71 实施结果：复用I70四层模块及原验证脚本，新增8项普通验证；最终定向18通过、1忽略，834项完整普通回归820通过、14忽略、0失败。真实官方源沿原UUID/原0.163.0清单，从4518912字节接续至6864065字节，前缀SHA256保持一致，已核实受控来源Range响应与追加；181.49秒后再次upstream_timeout，完整三件套仍未通过验证。原操作终态recovery_required、artifactsReady=false，未执行/安装/激活。后端检查、格式和脚本语法检查通过，内部未接IPC的dead_code告警保留；安装生命周期、真实Tauri和跨平台仍待完成，T7不提升。详见[CLI中断载荷续传](验证/2026-10-18-CLI中断载荷续传.txt)。

I72（受管CLI版本选用与旧版恢复核心，2026-10-18，实施责任：Agent Dock开发，D13/T7）：先补齐安装编排所需内部选用服务，不把选用记录等同OS/PATH安装完成，不注册安装IPC。I70已完整发布并由operations记artifactsReady的目录成为不可变候选版本槽；不移动/覆盖其中二进制，不改写外部npm/原生安装或PATH。唯一选用指针保存在config/config.db的settings键cli.codex.windows.selection，只保存候选准备操作UUID、前次准备UUID及settings revision，不增加明文配置/凭据或第二存储。当前仅Windows x86_64；后续必须把受管发现/调用与安装入口接上，不能仅凭指针存在宣称工具已使用新版。

输入为新的UUID v4操作ID、expectedRevision、明确confirm和activate(原准备UUID)/restore_previous动作。操作在验证/执行前持久化请求、原选用基线和原发行清单；同ID参数不一致拒绝，已完成同ID只重放原结果。目标必须为完成且artifactsReady=true的原准备操作；前次不存在不能恢复，同一已选版本不重复选用。获取固定选用目标锁及I70容量锁，重新核验三件套普通单链接/私有权限/大小/全SHA256，持有Windows禁止写入/删除的读句柄直到选用事务提交；不以DB ready替代文件核实。只从已核实槽执行固定codex.exe --version，以槽为工作目录、清除继承认证/工具环境，仅保留Windows系统与临时目录变量；沿用挂起绑定Job、30秒、各1MiB输出、超时/取消回收后代，严格要求codex-cli <精确稳定版本>输出。辅助程序只核对完整字节，不因--version通过就宣称沙箱功能已核实。

取消覆盖重读/原生探测，后台进程必须回收后才返回；最终CAS选用和操作完成结果同一SQLite事务，不在事务中途强制取消。任何大小/摘要/权限/运行版本错误、取消、外部revision变化或SQL失败均不修改旧选用；原候选和操作计划保留。数据库终态无法提交时保持待恢复，启动只标recovery_required，显式沿原ID重新核实并要求原基线未变，不自动重新运行或重设已变更指针。恢复旧版同样重新核实并探测原三件套，以一次CAS把当前与前次引用交换。并发外部非协作写入仍遵循§9边界，不能据Windows句柄证据外推其他平台。

I72 实施结果：新增`domain/cli_activation.rs`、`repository/cli_activation_repository.rs`、`application/cli_activation_service.rs`与`tests/cli_activation.rs`，扩展I70文件租约及既有版本进程核心，启动仅登记选用恢复。7项普通定向通过，842项完整普通回归827通过/15忽略/0失败；首次误用不存在结果列导致6项失败，已改为既有cursor_json收据并通过SQL提交失败/重启恢复检查。真实官方0.162.1发行摘要与本机333479728字节主exe一致；入口链接被拒后，将正文有界复制至隔离私有普通文件并核实固定全摘要，正式清空环境的原生探测确认精确版本成功、错误版本及预取消拒绝（1项显式通过）。共用Windows Job真实后代超时/取消/父退出回收另1项通过。整个核实过程120秒可取消预算，取消/释放future会通知后台停止，原生探测及句柄回收不强行丢弃。未执行辅助程序或接通安装IPC，受管发现/调用和完整安装编排尚未完成；0.163.0完整三件套仍未下载完，不能以旧版主exe或仓储夹具代替联合安装证据。T7不提升，详见[CLI受管版本选用与恢复](验证/2026-10-18-CLI受管版本选用与恢复.txt)。

I73（受管CLI发现与状态查询接入，2026-10-18，实施责任：Agent Dock开发，T6/T7/T8）：现有cli_list/cli_check_update/cli_check_latest经CliService统一读取SQLite受管选用快照，CLI查询中只有Codex包含已选候选；没有选用记录时保持原PATH行为。读取同一事务中的选用revision及完成准备清单；引用不存在/未ready/清单损坏显示受管核实失败，不从staging猜测候选或假报未安装。读取不创建候选目录、不预留下载空间，复用容量锁并重新核实三件套普通单链接/私有权限/大小/SHA256，持有读句柄到探测及返回前快照复核；选用/发行清单中途变化停止返回旧结果。查询可取消，取消不转成普通失败条目。

CLI候选明确标记path或agent_dock来源。已核实的受管槽与PATH按真实目标去重，受管规范路径优先代表同一入口；独立外部安装仍计duplicate。默认不对重复安装执行任一候选；明确选检只影响本次只读检查，不修改选用/PATH、不自动删除。受管文件无法核实时默认不执行其他Codex候选作隐式回退；损坏受管路径及其canonical别名从PATH候选排除，显式选中的独立外部候选仍可只读探测。受管候选探测使用I72清空环境/精确版本/Job规则，文件核实与原生版本核实分开显示；失败不把清单版本当作运行版本。npm latest仅为既有独立来源，不把受管核实失败显示成已安装最新版。文件租约与初始快照跨过远端元数据等待，最终返回前重新读取选用revision/原发行清单；晚取消丢弃结果，不返回等待之前的旧核实结论。

前端既有独立/settings继续使用第三方shadcn/ui，展示受管声明版本、文件/原生核实状态、前次恢复记录和错误码，以及每个候选的来源；不提供尚未接通的安装成功按钮。此阶段接通CLI只读发现与版本查询，配置发布/会话恢复仍按原精确工具契约及PATH归属门禁；受管实际调用、辅助程序原生布局/功能和完整安装IPC/UI须后续接通并验收，不能把发现条目视为工具已经使用该版本。

I73实施结果：以上只读链路已接入，CLI查询统一经Application Service；SQLite不新增迁移，仍为v8。851项完整普通回归835通过/16忽略/0失败；Windows隔离junction/SQLite/真实Node观察另显式通过，验证同目标合并、独立候选保留、明确选检、坏受管别名排除、活动取消及探测期间选用变更拒绝。正式npm公共DNS/TLS与Gemini当前版本共用回归另通过。TypeUI本轮会话未暴露远端MCP调用，使用已安装Fundamentals技能；第三方shadcn/ui真实组件12种深浅色/宽度/状态及键盘检查通过，浏览器夹具不代替Tauri。未取得完整官方三件套安装或辅助程序功能证据，不开放安装IPC，T6/T7/T8整项状态保持未完成。证据见[CLI受管发现与状态](验证/2026-10-18-CLI受管发现与状态.txt)。

I74（CLI受管安装编排与完整原生载荷联合验证，2026-10-18，实施责任：Agent Dock开发，D13/T7）：在I70～I73上增加持久化安装父计划，把官方发行清单、原选用基线、准备子UUID和激活子UUID冻结在同一operations记录。来源仍由后端固定官方release查询取得，不接受前端URL/摘要/物理路径；先审查后明确确认，审查十分钟有效。计划在任何载荷准备/执行前登记；同ID变参拒绝，完成重放原收据，不把当前选择退回旧结果。重新启动只分类待恢复，显式原ID恢复必须原选用基线/原发行计划不变，不自动启动候选。父状态不能仅因载荷ready成功，只有完整文件复核及精确原生版本通过、选用指针/激活子收据/父完成收据同事务提交才完成。下载失败保留同UUID恢复依据，取消不强行丢弃原子发布future；取消与最终选用提交由同一SQLite事务排序。下载阶段向准备子操作转交取消并等待其退出；激活阶段父取消参与100ms检查及最终提交，失败保留原选择。当前仅Windows x86_64的官方原始三件套布局，不修改用户外部安装/PATH，不自动运行管理员沙箱设置。

真实验证可只读取得本机已有三件套，但每份正文必须与本轮正式GET官方0.162.1发行清单的完整大小/SHA256一致，复制到隔离私有普通文件后才参与正式暂存、激活及发现链。不得以DB夹具ready替代真实字节，也不得把本地已核实缓存复用称为0.163.0公网下载成功。官方同tag源码helper_materialization.rs说明主exe旁的辅助程序优先于codex-resources查找，支持当前原始exe同槽布局；源文件不能替代辅助程序实际沙箱功能验收。完整三件套/安装编排联合核实后再开放安装IPC/UI；受管工具配置/会话调用、完整沙箱功能、其他CLI/平台和批量任务继续按原门禁推进。

I74实施结果：新增domain/application/repository的cli_install模块及tests/cli_install.rs、scripts/verify-cli-install.mjs，扩展激活事务并在启动分类中断父任务。858项完整普通回归841通过/17忽略/0失败，CLI安装定向7通过/1忽略；SQL父收据失败回滚全部选用/子状态、晚取消、原授权恢复和不可执行文件拒绝有证据。真实官方GET的0.162.1三件套359413128字节与本机只读正文完整摘要一致，初次原生联合观察发生栈溢出；将异步续传及观察代码的大缓冲移至堆后，沿原父/准备子UUID恢复，正式缓存复用、原生激活、受管发现runtime_verified及完成重放显式通过，74.59秒，源安装摘要未变化。未增加线程栈大小，也未以新操作掩盖原失败。当前不注册安装IPC/UI，实际沙箱功能、受管工具配置/会话调用、跨真实版本恢复和批量任务仍待完成或验证；0.163.0原公网操作不改变未完成结论。见[CLI安装编排与原生三件套](验证/2026-10-18-CLI安装编排与原生三件套.txt)。

I75（CLI安装产品入口与后台生命周期，2026-10-18，实施责任：Agent Dock开发，T6/T7/T8）：在I74完整原生三件套联合证据基础上，新增主窗口专用cli_managed_install_review/start/resume/status/list/cancel命令与独立/cli页面。旧通用安装/升级DTO保持拒绝，不接受前端URL、摘要、任意路径或命令。审查仍由后端取得固定官方latest清单，十分钟内确认；开始/恢复返回持久化状态，独立后台worker继续执行，离开页面不取消安装。单进程运行槽及规范化目标跨进程锁覆盖确认、全部下载/原生核实和最终收据；同ID同修订重复开始只查询原任务，变参拒绝。后台异常登记待恢复，不用完成响应掩盖异常。正常关闭与任务准入共用互斥状态，活动安装期间拒绝退出，空闲时关闭准入再恢复直连/停止路由，退出准备失败重新开放准入；异常退出只在下次启动分类，原ID恢复须再次明确确认。

任务列表按created_at/UUID降序游标分页，1～50条；返回父任务，不混入准备/激活子记录。过期未执行审查标记failed/conflict，不占有效审查上限；原ID仍可查询失败。未开始审查取消直接终态；失败恢复任务可放弃为cancelled并保留原恢复依据；运行任务仅登记取消并等待安全边界，提交不强行中断。完成重放显示历史收据，不把旧收据当作当前选用；当前实际状态由独立发现核实。UI使用第三方shadcn/ui Card/Button/Dialog/Badge、统一主题令牌和语义进度条，显示官方版本/三件套大小与摘要、确认期限、原操作ID、状态/失败码和恢复入口，离线/不支持不得模拟成功。CLI发现从设置迁至独立/cli；本次范围仅Windows x86_64官方Codex原始三件套受管安装与选用，不修改外部安装/PATH，不表示配置发布/会话已调用受管版本，不自动执行管理员沙箱设置。公网完整下载、真实Tauri交互、其他CLI/平台、批量升级及真实版本回退须分别验收。

I75实施结果：六个主窗口IPC与独立/cli已接通，CLI发现迁出/settings；后台单任务/重复调用、跨进程锁、关闭准入、过期分类、待处理/历史分页与原ID取消/恢复已实现。真实第三方shadcn Progress通过官方registry安装，并补确定进度ARIA值及减少动画偏好；其余复用Card/Button/Dialog/Badge和统一令牌。862项完整普通回归845通过/17忽略/0失败，安装定向11通过/1忽略，cargo check/格式/前端构建通过。复用I74官方0.162.1清单再次完整核对源三件套，隔离正式后台入口准备→原生激活→完成收据→发现runtime_verified显式通过（97.82秒），活动退出拒绝、完成释放及原安装全摘要不变有证据；不是公网完整下载或真实Tauri联合交互通过。32种UI组合无溢出、44px按钮、最终浅/深色最小对比度4.741667/6.207065，确认键盘和失败重试同ID通过；使用本地TypeUI Fundamentals，未暴露远端MCP。其他CLI/平台、批量升级、受管工具调用和辅助程序功能仍待完成或验证，整项状态不提升；见[CLI安装产品入口](验证/2026-10-18-CLI安装产品入口.txt)。

I76（受管CLI升级审查与前次恢复，2026-10-18，实施责任：Agent Dock开发，T7）：扩展I75同一父任务，不另建并行任务系统。审查意图为install/upgrade/restore_previous；旧请求省略意图仍为install，旧计划省略新增字段仍可读取。升级只针对SQLite已选受管Codex，比较后端固定官方latest与当前完整准备清单中的稳定SemVer，目标必须严格更高；无受管选择、同版或较旧返回稳定冲突，不接管外部PATH安装。恢复只取当前选择的previous准备UUID，冻结原选择、目标清单和激活子UUID，十分钟明确确认；不接受前端指定目标UUID、版本、URL、摘要或路径，不发HTTP、不重建缺失旧槽。当前文件损坏不阻止恢复完整旧槽，目标旧文件缺失/变更或原生版本不符必须停止并保留当前选择。

新计划保存意图及可取得的当前声明发行清单；确认/恢复/提交检查原选择、冻结清单与意图，恢复目标必须仍为原previous，升级目标必须仍高于原声明版本。下载/激活共用既有运行槽、安装目标锁、取消、退出保护与父子/选用同事务；恢复直接重新核实旧槽，不把校验字节称为下载进度。提交成功后新选择的previous为执行前当前UUID，可按同一规则再次审查切回；历史完成重放仅返回原收据，不覆盖后续选择。恢复失败可原ID明确继续，取消/放弃及启动分类沿用I75。/cli展示当前声明版本、目标版本、操作类型、原ID及历史收据；确认文案区分下载升级与本地恢复，实际当前版本仍经发现核实。只在I74/I75已核实Windows x86_64原始三件套范围开放，不把仓储夹具成功当作真实跨版本或Tauri证据；批量升级、其他工具/平台、真实跨版本及沙箱功能仍分别验收。

I76实施结果：受管升级及前次恢复已接通原六个主窗口命令和独立/cli。后端严格比较稳定SemVer，冻结当前声明/目标清单及意图；恢复只核实现存旧槽，当前损坏可恢复完整前版，完成重放不覆盖后续选用。新增7项普通测试，完整870项中852通过/18忽略/0失败；cargo check、格式及前端构建通过。隔离正式后台入口完成官方完整摘要缓存的0.161.0安装→0.162.1升级→当前helper缺失时恢复0.161.0→再次恢复0.162.1，显式原生测试1通过（196.52秒），最终revision4且旧收据重放保持后续选择；六个源文件717519640字节前后全摘要一致，原安装及PATH未改。第三方shadcn/ui与本地TypeUI Fundamentals的96种意图/主题/宽度/状态组合、对比度、键盘及失败重试检查通过，恢复不显示下载进度。组件API替身不替代真实Tauri，固定版本缓存复用不替代公网latest完整升级；受管工具调用、辅助程序沙箱功能、批量升级、其他工具/平台与真实桌面仍未完成或验证，T7及77项整项状态不提升；见[CLI升级与前次恢复](验证/2026-10-18-CLI升级与前次恢复.txt)。

I77（受管Codex会话入口归属，2026-10-18，实施责任：Agent Dock开发，S1/S8/T7）：会话索引与恢复命令在Application层解析实际CLI。Windows x86_64且SQLite存在受管Codex选用时，Agent Dock内这两个入口使用已选UUID的固定绝对exe，不依赖PATH优先级；其他PATH安装不改变明确选用。先按安装→选用顺序持有I75/I72规范化目标锁，再读取选用/完整ready清单，核实三件套大小及完整摘要、固定--version精确匹配，并按原生会话契约核实版本。文件读租约及选用锁持有到索引返回或恢复命令构造完成；索引写入前及恢复命令返回前核对原选用/清单。缺失、损坏、未知或未核实版本明确失败，不回退PATH、不下载、不修改选用或原生日志。不存在受管选择时保留原唯一PATH版本核实和重复来源拒绝行为；I77仅覆盖会话入口，配置发现/发布的当前入口归属由后续I78规定。

恢复命令只预览/复制，不自动启动交互工具；受管exe使用绝对路径，PowerShell无论是否有工作目录均以调用运算符执行，参数保持逐项单引号转义。返回已核实版本、path/agent_dock来源及可选受管修订/准备UUID；页面使用既有shadcn Card显示来源及过期边界：之后切换或删除文件可能使已复制命令失效，执行前应重新生成。原生来源身份、Gemini项目标记与凭据脱敏按既有会话合同继续核实；命令不嵌入凭据。验收须覆盖完整性失败无PATH回退、锁冲突、选用/清单变化、未知版本、命令转义及无工作目录、真实官方缓存的受管版本与会话索引/恢复联合入口；组件夹具、内部仓储收据不能替代真实原生版本核实或交互恢复。

I77实施结果：CliService会话入口解析已接通正式索引和恢复命令，安装/选用两类目标锁及完整文件租约覆盖操作；原快照/原生版本/来源核实、失败无PATH回退及无目录PowerShell调用均实现。新增3项普通测试，完整874项855通过/19忽略/0失败（113.40秒），后端检查、格式与最终前端构建通过。官方0.162.1三件套359413128字节完整摘要缓存、正式原生激活及规范化原生日志的17事件索引/恢复预览联合测试另显式1通过（136.04秒）；PATH两个候选未执行，锁竞争、exe写拒绝、清单变化conflict及缺helper稳定失败有证据，源文件和日志前后不变。真实shadcn卡片展示来源/修订、核实中清除旧命令，8种主题/宽度/来源组件、44px按钮、对比度及键盘/失败注入通过；使用本地TypeUI Fundamentals，浏览器API为夹具。真实Tauri/交互恢复、新模型会话、受管Provider配置归属、批量任务与其他工具/平台仍待完成或验证，S1/S8/T7及77项整项状态不提升；见[受管Codex会话入口](验证/2026-10-18-受管Codex会话入口.txt)。

I78（受管Codex配置入口与预览归属，2026-10-18，实施责任：Agent Dock开发，P8/P14/T7/T14）：工具配置发现、脱敏读取、通用差异/发布及Provider直连审查/执行复用I77的Application CLI解析。SQLite已选受管Codex对这些Agent Dock入口生效，完整三件套及精确原生版本重新核实；坏文件、清单或未核实版本不回退PATH。配置发现仍可显示真实文件/哈希，但无法核实CLI时能力只读；发布必须失败。解析持安装→选用两类目标锁与文件租约，覆盖差异读取或完整加密恢复点/发布/收据事务，不在发布后才取得CLI锁。跨未参与锁协作的外部改写仍受原安全发布合同限制。

通用配置读取/差异返回可选cliRevision，通用预览/发布及直连selection接受可选expectedCliRevision；只接受正整数且至多i64最大值，默认None且序列化省略，兼容旧外部PATH请求与完成收据摘要。通用预览核对读取时修订，发布核对预览时修订；直连首次预览可省略并由后端补齐当前受管修订，传入已有修订时必须一致；直连执行无受管修订不得改写受管配置。外部PATH使用None，受管/外部转换或任何选用修订变化要求重新审查，不因版本字符串相同而跳过。已完成原操作优先重放历史收据，不用当前选用重新发布。工具原生版本兼容范围不随安装或归属扩大，已核实配置路径与密钥链/ADBK/1恢复点合同不变。

前端仍使用第三方shadcn/ui及独立/providers/switch、/tools路由；审查显示受管修订/实际版本，确认提交原预览selection，不自行重新拼接修订。通用编辑器传递读取/预览修订，readonly预览不能发布；错误保留草稿并提示重新读取。验收覆盖修订输入边界/旧请求摘要兼容、坏受管文件无PATH回退与无备份副作用、预览后修订变化、历史幂等、通用与直连成功的原始配置保留和加密恢复点；真实官方缓存、系统密钥链、原生读取生产发布文件的联合观察与组件夹具分别留证，不把回环响应当真实账号或生产路由验收。

I78实施结果：工具配置发现/脱敏读取/通用预览与发布、Provider直连审查/执行共用CliService解析，原生版本/完整文件/选用修订均核实，锁和文件租约贯穿操作；完成收据在重新解析前重放。前端独立/tools与/providers/switch显示/提交原审查修订，预览期间禁止编辑、发布期间禁止关闭、只读原因/失败草稿/旧预览清理已实现；总览引导文案同步已核实能力边界。新增3项普通测试，877项858通过/19忽略/0失败（108.00秒）；初次误计数据库备份的新增断言已修正并保留失败输出。官方0.162.1完整三件套缓存/正式激活、系统密钥链、直连和2次通用发布、4份ADBK恢复点、修订过期/遗漏/坏helper拒绝、旧收据重放及原生受管exe读取同文件联合验证显式通过（252.01秒）；唯一PATH/重复候选拒写另显式通过，源全摘要不变。第三方shadcn/ui、本地TypeUI、16种主题/宽度/来源/入口组合及键盘/失败/只读/草稿保护通过；浏览器API为夹具。未扩大版本范围，真实Tauri/账号/交互切换、其他CLI/平台、批量任务和完整辅助程序功能仍未验收；P8/P14/T7/T14及77项整项状态不提升。见[受管Codex配置入口](验证/2026-10-18-受管Codex配置入口.txt)。

I79（路由令牌持久化与恢复，2026-10-18，实施责任：Agent Dock开发，R3/R10/R11/T14）：在工具原生路由投影之前实现独立令牌生命周期，不把令牌准备当作工具接管或Provider资格核实。仅对路由页面列出的Claude Code/Codex/Gemini CLI/Grok Build，按静态契约声明的header_token/api_key_token准备256位操作系统随机令牌；loopback_untrusted不自动转换。正文只在清零内存及系统密钥链，IPC/SQLite/日志/导出不返回正文。账户固定agent-dock、route/<tool_id>/<UUID v4>，不同工具和轮次隔离。

SQLite v9迁移仅扩展credential_pending_operations.owner_kind允许tool，保留原记录、唯一所有者预约及迁移前一致性备份。生成请求携UUID、工具、可空expectedRevision和confirm；null表示不存在，已有第零版用0区分。生成/轮换须当前工具非routing/aggregation且无工具配置pending，持凭据写锁；事务先登记不可变旧/新引用、请求摘要和恢复计划，然后写新密钥链并完整回读，再CAS提交route_credentials修订和pending阶段，最后清理旧引用。失败不先删除旧条目；set返回不确定时只回读新引用，不重写旧引用。新内容缺失且旧引用可读则清理未引用新槽并终结为rolled_back；密钥链不可用或状态不明保留recovery_required。已提交新引用可读时只继续旧引用清理，清理失败返回可见cleanup_required并保留pending；恢复不会重新生成或轮换令牌。原操作完成收据优先重放，不改变后续修订。

正式主窗口命令提供状态、明确确认的准备/轮换及原ID恢复，独立/routing使用第三方shadcn/ui显示缺失/已准备/不可读/待恢复及真实修订。不得复制或显示正文；状态明确工具配置尚未由本操作修改，已在路由/聚合模式时不允许轮换。启动恢复先协调tool令牌pending，再进入原路由恢复；当前工具契约与Provider生产门禁保持原状态，真实工具投影和退出直连恢复仍须继续实现和验证。验收覆盖首建/轮换/幂等/并发修订、写入不确定、提交失败、回读失败、清理失败、中断重开/原ID恢复、非法引用和元数据漂移、数据库v8迁移及非敏感状态/日志；系统密钥链与浏览器组件分别留证。

I79实施结果：四工具独立路由令牌的准备/轮换、主窗口IPC、SQLite引用CAS及日志式恢复已接通；密钥链set结果不确定时完整回读、不重写，新引用提交后才清理旧条目，清理失败可按原ID继续，启动恢复不重新生成。0009迁移保留旧Provider/MCP/sync待完成记录与唯一所有者预约；数据库备份/恢复支持v9。新增17项普通测试及1项显式Windows系统密钥链测试，定向通过；完整895项回归875通过/20忽略/0失败（137.79秒）。首轮全量发现备份启动补交遗漏v9，873通过/2失败/20忽略，已修复并保留原输出。真实Windows密钥链生成/轮换/数据库重开与清理读回通过；第三方shadcn/ui与本地TypeUI Fundamentals的16种状态/主题/宽度组合、44px按钮、对比度、键盘焦点、失败/原ID恢复及真实Hash路由忙碌导航/关闭保护通过，API为明确组件夹具。生产工具契约与Provider资格门禁不变；工具原生认证投影、请求归属、退出直连恢复、真实Tauri/账号及跨平台仍未完成或未验证，R3/R10/R11/T14及77项整项状态不提升。见[路由令牌生命周期](验证/2026-10-18-路由令牌生命周期.txt)。

I80（Responses原生路由入口，2026-10-18，实施责任：Agent Dock开发，R2/R3/R7/R8）：增加契约明确登记的`/agent-dock/<tool>/v1/responses`入口，先实现Responses到Responses的语义保留转发，复用候选选择、超时、取消、重试边界和尝试日志；其他上游协议在发送前返回稳定不支持，不将此子范围当作四协议转换完成。只覆盖同步POST的字符串/数组input，保留工具调用、图片、推理、encrypted_content及其余同协议字段，仅按实际路由模型改写model；previous_response_id、conversation、item_reference和background=true涉及服务端状态归属，当前明确拒绝，不在Provider间猜测恢复。模型/stream/请求体/来源与令牌先校验；原生Bearer槽位只在契约明确api_key_token+authorization时处理，其他槽位不推断。

Responses同协议非流式先有界读取并核实完整JSON/响应ID/模型/终态再返回；流式按有界SSE事件组帧，完整事件校验后发布，不能在错误事件尚未收齐时泄露原始错误正文。保留正常事件正文和关联字段，忽略心跳对空闲计时的影响；响应ID/模型漂移、序号倒退、终态后新事件或截断均失败。completed才记成功；failed/incomplete/error不重放，保留已核实用量并发脱敏终止错误；取消/传输中断保持结果未知。input_tokens包含cached_tokens，普通输入=input-cached，output_tokens已包含reasoning_tokens，不重复相加；缺少计量/缓存细分保持未知，非默认service_tier和未知计价细分不推断费用。正常流每事件1MiB、非流式10MiB上限，与请求10MiB上限分别检查。

流式事件范围明确为created/in_progress、三类终态、output_item/content_part、output_text/refusal、function_call_arguments以及reasoning_text/reasoning_summary_text/reasoning_summary_part的已声明事件；未知事件返回unsupported_format，不把任意response前缀当作正常正文。字段仍在这些事件内原样保留；托管工具专用流事件须另行核实后开放。非流式托管输出仅透传并标记未知计价，不推断费用。

依据为OpenAI Docs检索到的官方Responses流事件/用量文档索引及隔离联合观察；本轮直接官方页面返回403，不记为成功读取，不解除生产工具版本和Provider资格门禁。新增隔离HTTP/SSE及可选真实Codex原生联合验收，必须分别标明合成上游、系统密钥链、真实CLI和真实远端账号的边界；工具文件自动投影和退出直连恢复仍需后续实现。

I80实施结果：契约登记的Responses原生入口已接通Responses同协议JSON/有界SSE转发，保留正常字段和关联，仅改写路由模型；未知流事件及有状态请求明确拒绝。Bearer/独立上游凭据、错误脱敏、缓存/推理计量、大小限制、非流式/SSE空闲超时及取消已实现。新增16项普通测试及1项显式原生联合测试；定向16通过/1忽略（4.06秒），完整912项891通过/21忽略/0失败（168.01秒）。真实Windows Codex 0.162.1经Axum访问本机合成上游及系统密钥链联合验证显式通过（30.31秒），原安装/原生配置与认证文件保持不变，测试引用删除读回通过。Bearer模式与Provider允许资格由隔离测试SQL设置，不能冒充生产投影；直接官方页面403未记为成功读取。生产工具/Provider门禁、工具自动接管、退出直连恢复、跨协议入站、真实账号/Tauri及其他平台仍未完成或未验证，R2/R3/R7/R8及77项整项状态不提升。见[Responses原生路由入口](验证/2026-10-18-Responses原生路由入口.txt)。

I81（Codex路由投影与字段恢复，2026-10-18，实施责任：Agent Dock开发，R3/R10/R11/P14）：在接管编排之前实现Codex 0.162.1的纯配置转换，使用六个已核实原生字段及独立路由令牌；入口固定为`http://127.0.0.1:<port>/agent-dock/codex/v1`，客户端追加responses后匹配I80路径。只接受明确routing已核实、api_key_token+authorization、准确槽位和Responses后缀的契约；生产契约不随内部转换开放。令牌必须为I79生成的64字节小写hex，不接受Provider凭据或通用文本补丁。投影设置model/model_provider、Agent Dock名称、Responses wire_api、本机地址和令牌；互斥认证/后端/模型覆盖字段沿用已核实直连拒绝范围。

恢复必须同时持有加密恢复点解密所得接管前字节、本次路由目标参数与当前文件。只恢复六个受管字段，保留当前非受管字段/其他Provider/注释；恢复点中缺失的字段删除，不复制整个旧文件。当前受管语义须完整等于本次路由投影或完整等于接管前基线；任一受管值/令牌被外部改变、类型或父表冲突、认证覆盖新出现即停止，不能借恢复覆盖用户改动。恢复已完成时幂等返回当前字节，不改变其他编辑。字段比较使用包含秘密的内存指纹，差异仍脱敏；原始/目标字节仅在清零内存，不序列化到DTO。转换本身不写文件/数据库、不创建备份、不改变模式；正式Application接管仍须先持久化加密恢复点与计划，复用目标锁/原子发布和CAS，退出恢复读回成功后才停监听。

验收覆盖真实Codex经I80访问本机合成上游改用此投影、原生auth不变、恢复后原生直连读取、空槽/既有槽/多Provider/未知字段、互斥字段、受管冲突、重复恢复、令牌/模型/端口/契约边界和原子发布复用。不得把纯转换/隔离CLI验证当作产品启用或完整退出恢复；系统密钥链、上游与平台分别标明，未接通正式命令仍记未完成。

I81实施结果：新增Codex 0.162.1路由配置投影与字段恢复转换，精确契约/令牌/模型/端口校验，复用原生六字段和脱敏预览；恢复只还原受管字段，保留外部项目/注释/其他Provider，受管冲突和新认证覆盖拒绝。新增7项普通测试通过（0.18秒）；首次协作测试遗漏pending被备份门禁拒绝，已补齐前置计划并保留失败输出。完整919项回归898通过/21忽略/0失败（135.35秒）。真实Windows Codex、系统密钥链和本机合成上游联合验证显式通过（29.74秒），实际投影生成路由配置并完成请求，恢复后原生features list可读取且不改配置，测试凭据清理。路由能力、Bearer模式和Provider资格只由隔离测试授予；正式Application接管/计划提交、命令/UI、退出与启动恢复仍未完成，不解除生产门禁，不提升R3/R10/R11/P14及77项整项状态。见[Codex路由投影与字段恢复](验证/2026-10-18-Codex路由投影与字段恢复.txt)。

I82（路由接管持久化，2026-10-18，实施责任：Agent Dock开发，R3/R10/R11）：先补齐Codex单文件接管的Repository事务边界，生产契约与命令保持关闭。接管需要既有direct绑定、已准备的独立工具令牌、已核实且允许路由的Responses/API Key Provider和启用的failover成员；冻结绑定、完整成员及其Provider/模型/凭据引用、路由策略、监听端口与快照修订。登记pending与来源核对同事务完成，提交时重新核对来源，并要求唯一完整发布收据、当次加密接管点与操作回滚点、首次加密恢复点及原pending计划一致。令牌原引用保留，只在提交事务中将认证模式晋升为api_key_token并增加修订；失败时模式不变。

活动接管以settings中的专用类型化本机记录保存，包含操作身份、非敏感请求、路径/哈希、令牌引用及已封存接管恢复点；与绑定、文件快照和完成收据同事务提交。读取时交叉核对完成操作/收据、绑定、快照、备份完整索引及令牌，不从任意历史JSON猜测当前接管归属。操作ID重放只返回原结果，不再次发布或提交。源文件不存在的首次接管暂不支持，避免将字段恢复伪装为删除文件协议；后续独立明确该边界。此记录属于设备运行状态，不进入跨设备快照。存在活动接管或接管pending时，内部模式改写、端口变更及直接停止/退出恢复捷径须拒绝，留待正式字段恢复管线处理。数据库提交失败保留pending与密文，原ID可在来源仍匹配时补交；标记恢复后只允许既有确认回滚。Application编排、退出/启动重接管、生产资格和真实账号验证不属于本增量完成声明。

I82实施结果：补齐Codex单文件路由接管的类型化计划、来源摘要与pending同事务登记，以及发布后的绑定、令牌认证模式、活动接管记录、文件快照和完成收据同事务提交。核对启用队列全部Responses/API Key成员、Provider/模型修订及凭据引用、策略、端口、绑定和快照；提交必须具有完整发布收据、当次加密接管点/操作回滚点及首次恢复点。活动记录重开后交叉核对，不导出设备运行记录。存在活动接管或pending时，停止监听、退出内部恢复、模式/Provider切换、普通配置发布、项目工具绑定写入及导入绑定覆盖均拒绝，端口变化拒绝。新增10项隔离集成测试通过（3.40秒），完整929项回归908通过/21忽略/0失败（121.35秒）。首次样例误用不存在列、第二轮未标记恢复就调用回滚、后续样例遗漏策略父记录的失败输出均保留并已修正。真实文件原子发布和加密恢复点使用MemoryCredentialStore；本轮未执行真实密钥链/CLI/账号/Tauri或跨平台验证。Application接管/恢复编排、命令/UI、退出与启动重接管尚未接通；生产工具契约、Provider资格和整项状态不提升。见[路由接管持久化](验证/2026-10-18-路由接管持久化.txt)。

I83（Codex接管与直连恢复编排，2026-10-18，实施责任：Agent Dock开发，R3/R10/R11）：在I81/I82上接通内部Application真实文件流程，接管与恢复共用control_gate、监听server_gate、credential→backup→规范化目标锁，拒绝监听未启动/端口不符和其他pending目标；精确契约/版本继续门禁，尚不开放生产命令。接管前回读所有启用上游API Key与工具独立令牌，密钥链字节须在每轮发布及提交前不变；既有首次恢复点需验证密文、解密及路径归属，每轮新接管点/回滚点必须在发布前完成。文件读回与来源再核对后才提交I82事务；发布后故障标记原pending待恢复，确认回滚恢复接管前状态，不自动重放。

退出单工具路由使用新操作ID，冻结活动接管记录、绑定/快照修订与直连Provider身份；从当次接管恢复点核对密文哈希/大小并解密，验证规范化路径及原基线哈希。当前文件只按I81恢复六字段，外部受管冲突停止，非受管编辑保留；恢复前为当前含令牌文件创建加密操作回滚点，原子发布读回后同事务改为direct、提交快照/完成收据并移除活动接管。工具令牌引用与api_key_token模式保留，不在恢复时删除或重生成；已恢复配置不再含本次入口令牌，后续轮换由I79处理。恢复失败保留活动接管与pending、监听继续；恢复操作回滚只恢复其发布前路由文件，不能移除活动归属或改变绑定。全部完成收据优先重放，不重新写文件。非协作进程最后替换竞态仍按第9章，不宣称消除。正常退出保存意图/恢复所有工具和启动重新接管、CLI租约/正式路径解析与IPC/UI在后续接通前仍不计完成；隔离契约与MemoryCredentialStore不得当作生产或真实账号证据。

I83实施结果：新增crate-private `RoutingTakeoverService`，接通真实SQLite、原子配置发布器和加密恢复点的Codex单文件接管与直连字段恢复；字段恢复保留外部非受管编辑和工具原有认证槽内容，工具独立令牌保留在密钥链且生成令牌字节不残留于恢复文件。接管/恢复使用路由控制与监听门、凭据/备份/目标锁，认证引用和来源在原子发布边界复核，数据库提交失败保持原绑定、活动记录与监听，明确回滚后允许新ID重试。新增12项隔离集成测试通过（3.76秒），完整931项回归910通过/21忽略/0失败（132.20秒）。修正前断言失败输出保留。测试未使用真实系统密钥链、Codex安装、Provider账号、桌面Tauri或其他平台。仍无IPC/UI/生产CLI租约调用方；退出入口不能自动恢复活动接管而会安全拒绝退出，启动重接管仍未实现，生产路由契约门禁不变，不提升R3/R10/R11或77项整项状态。见[路由接管与直连恢复](验证/2026-10-18-路由接管与直连恢复.txt)。

I104（Codex 活动接管的正常退出恢复，2026-10-18，R10，历史分期，恢复意图删除错误由 I105 纠正）：`AppService::prepare_close` 在统一 `control_gate` 内先保存全部内部路由恢复意图，再读取活动接管记录并用 `CliService` 持有 CLI 选用/安装锁与租约，复核精确版本、契约配置路径及当前 CLI 快照；当前规范化目标必须等于持久化接管路径。随后依据实际文件哈希构造新恢复操作，复用 I83 原子字段恢复；当时实现将 Codex 恢复提交与对应恢复意图移除放在同一 SQLite 事务，此删除行为违背 R10，现已移除，当前规则见 I105。版本、路径、哈希、密钥链、发布或数据库提交失败时退出准备返回错误，路由仍保持运行且恢复依据保留。应用命令已传入固定 `AppPaths` 和系统凭据存储。隔离文件/SQLite 恢复与既有关闭串行化测试通过。生产接管命令/UI、恢复 pending 的重试/回滚交互、真实 Tauri/系统密钥链/已安装 Codex 及跨平台尚未验证或完成；I104 不解除生产路由资格门禁，也不提升 R3/R10/R11。见[正常退出恢复活动接管](验证/2026-10-18-正常退出恢复活动接管.txt)。

I105（活动接管启动审查与恢复意图保留，2026-10-18，实施责任：Agent Dock 开发，R10）：发现并关闭 I104“直连恢复删除用户恢复意图”与需求 R10 的实现冲突，按 §9.6 保留带原生接管操作 UUID 的条目；其他工具的关闭、关闭重试、失败的监听启动不能丢弃它。通用绑定恢复在事务内遇到已无对应活动接管的原生意图即拒绝，不改任何工具绑定、不启动监听、不写工具文件，错误通过既有运行状态向 UI 呈现。正常退出后的新原生投影、CLI/凭据重新审查和新接管收据仍未实现，继续列为 R10 未完成，不使用通用模式恢复替代。

I105 启动路径：Tauri setup 仅启动 `AppService::resume_routing`；Application 在统一控制锁内用阻塞任务读取数据库和审查 CLI/文件/密钥链，避免阻塞窗口 setup。活动 Codex 接管使用正式契约、CLI 选用/版本租约和规范化路径；只读审查持 credential→backup→target 锁，拒绝同目标 pending，核对端口、已提交文件哈希、六个原生字段与当前工具令牌、加密接管恢复点、绑定/快照来源及最终读回，再允许 Axum 监听。配置外部修改、令牌变化、备份损坏、契约/版本/路径/端口不符均停止并记录错误；不自动续做 pending。生产 routing 契约仍未核实，因此不开放生产接管。崩溃后完整接管的隔离审查与正常退出后重新投影是不同路径。

I105 幂等边界：内部绑定的退出与恢复各增加一次 revision，重复恢复仅接受原 revision 或原 revision+2 的相同模式、相同 current/direct Provider；原 revision 最大为 i64::MAX−2。变更 Provider、修订越界和损坏意图均失败并保留原状态。隔离验证、此前失败与最终结果见[活动接管启动审查](验证/2026-10-18-活动接管启动审查.txt)。真实系统密钥链、正式 CLI 路径租约、桌面启动/关闭与跨平台未验证；R3/R10/R11 不提升整项状态。

I106（正常退出后的原生重新接管，2026-10-18，实施责任：Agent Dock 开发，R10，实施合同）：I105 的原生意图仅在真实直连恢复提交时获得类型化 `nativeResumePlan`，与恢复收据及工具快照同事务保存；计划只含格式版本、旧接管 ID、恢复 ID、规定目标路径和新的接管请求（新 UUID、旧 Provider/模型/端口、恢复后绑定修订、当前令牌修订、恢复后文件哈希），不含凭据正文。恢复操作完成游标保留同一计划作为不可变来源。历史只有标记而无计划的意图继续返回 RecoveryRequired，不从未核实状态猜测授权。没有重启意图的手动直连恢复不生成自动接管计划。

I106 发布与失败边界：启动须核对计划与旧接管完成记录、直连恢复完成记录、当前绑定/令牌/快照，取得正式 CLI 版本/选用租约，解析正式契约目标路径并比较持久化路径；按已核实契约启动监听后，以同一个计划 ID 复用接管的锁、凭据回读、加密恢复点、原子发布和联合提交。每轮发布与最终提交复核原生计划，不能用新 ID 绕过 pending。成功事务将意图更新为新活动接管的身份和修订，移除已消费计划；重复启动只审查新活动接管，不重复发布。未发布且无 pending 的失败可停止本次新建监听；已形成 pending 或接管已提交时保留监听及恢复依据，不能假设文件仍直连。原生恢复后被外部修改、Provider/令牌/端口/绑定变化、损坏收据及未核实契约须拒绝；生产门禁不改变。实现和验证结果另行追加，不以本合同宣称已完成。

I106 实施结果：新增 `RoutingResumePlan` 和 `routing_resume_repository.rs`，接通真实直连恢复提交→重开 SQLite→原子重新投影→新活动接管与意图联合提交。计划只在恢复提交事务生成，计划 ID、旧接管完成记录、恢复完成游标/请求摘要、绑定、令牌及文件快照交叉校验；计划纳入接管来源摘要，并在监听后与发布边界重核。终止或明确回滚的计划不自动换 ID 重试，保留意图并要求重新审查；无重启意图的手动恢复不生成计划。未核实生产契约在取得 CLI 和启动监听之前拒绝，既有生产门禁不变。

I106 取消边界：启动等待方取消不会中断已经安排的阻塞发布任务。`AppService::resume_routing` 将 owned 控制锁移入该任务，持有至监听和恢复错误状态持久化完成，避免等待方取消后关闭准备与发布并发。没有进入 pending 的失败可停止本次新建监听；有 pending 时保守保留监听，后续明确回滚原子恢复文件。完整正常退出后内部重接管、重复启动/下一轮关闭、16 类变化拒绝、发布前计划变化及提交失败回滚的隔离测试与最终套件结果见[原生重接管](验证/2026-10-18-原生重接管.txt)。完整生产 CLI/系统密钥链/Tauri 联合链、生产入口、pending 产品交互及跨平台仍未完成或验证，R10 保持未完成。

I106 验证结果：新增 5 项测试；最终完整 950 项库套件为 929 通过、21 忽略、0 失败（141.78 秒），格式与差异检查通过。首次新增拒绝场景因夹具写入了约束不允许的 Provider 枚举失败，已按既有 unknown 修正，未修改数据库约束；失败与修正后的原始结果均保留于上述证据。测试不替代真实生产环境和整体 77 项验收。

I107（路由配置恢复产品入口，2026-10-18，实施责任：Agent Dock 开发，R10/T14，实施合同）：新增独立 `/routing/recovery` 路由，直接使用现有主窗口 `tool_pending_operations`、`operation_status`、`tool_recover_pending` 和运行状态 API；只对 `routing_takeover` / `routing_restore` 待完成记录提供明确回滚，不假造尚未实现的向前续做。接管回滚恢复接管前配置；直连恢复的回滚恢复此前路由配置，不能显示为恢复直连。确认前展示工具、原操作 ID、受影响文件及回滚方向；提交使用原 ID，不创建替代操作。收到匹配原 ID 的 `rolled_back` / `not_published` 收据才报告回滚成功；IPC 失败、结果不明及刷新失败各自保留，不以空列表代替错误。提交期间禁止导航和关闭，不强制中断原子阶段，允许独立核对原操作状态和经再次确认重试。

I107 协调边界：主窗口回滚命令取得路由控制锁，将 owned 锁移入阻塞任务，避免取消等待时原子恢复与启停/退出并发；ToolService 按 credential→backup→规范化目标顺序持锁至回滚收据提交。不自动停止监听，不消费正常重启意图，不改变原生契约门禁。界面使用现有第三方 shadcn/ui、统一令牌和本地 TypeUI Fundamentals，无新语义 CSS 类；完整产品/桌面验收另记证据。

I107 实施结果：新增独立 lazy 恢复页及主导航、本地路由和工具 pending 入口，工具入口携带原 UUID。回滚确认与成功反馈区分接管前状态和此前路由状态，原 ID 核对/再次确认重试及进度/列表/监听错误分别呈现。收据 URL 登记保留其他查询和页面实例；回滚后直接同步父级 pending 列表，避免重复刷新任务提前解除全局 busy。路由接管与配置恢复 37 项既有定向测试通过，前端构建与格式/差异检查通过。浏览器显式 API 替身验证两种方向、原 ID、错误回执、键盘焦点、忙碌导航/关闭保护、刷新失败、四种主题/宽度组合、文字对比度和 44px 控件；首次固定延时夹具失效及确定性重跑结果均保留。新入口未验证真实 Tauri/系统密钥链联合链、命令取消、正式接管或跨平台，不以该页面完成替代向前续做和整体 R10/T14 验收。见[路由恢复页面](验证/2026-10-18-路由恢复页面.txt)。

I108（完整轮次复制，2026-10-18，实施责任：Agent Dock 开发，S7，实施合同）：新增主窗口 `session_copy_markdown`，输入仅为会话 UUID 和可空的轮次锚点消息 UUID；空锚点复制全部已索引会话，非空锚点由后端读取同一完整 SQLite 快照确定轮次，不使用前端筛选/分页结果拼接。首批轮次边界仅采用 I67 原生 Codex 0.162.1 主会话证据：同一 `turn_id` 的唯一 `task_started` 至唯一 `task_complete`（含两端），按原始序号包括其中没有显式 turnId 的系统事件；完整会话首事件须核对 session_meta 版本和来源身份。缺少起止、重复轮次 ID、起止倒序、区间混入其他轮次或原始 ordinal 损坏时拒绝，不将工具步骤当作完整轮次，不推断 Claude/Gemini 边界。完整指已索引起止区间，不承诺源日志后续不再追加或终态代表成功。Markdown 复用现有事件正文/脱敏元数据格式，图片保留引用而不读取 URL/文件；复制出口复用 I33 凭据内容检查及前后凭据复核，超过 16 MiB 明确拒绝、不截断。页面明确显示复制范围，只有后端生成成功并写入剪贴板后提示成功；失败不写入部分内容，重复点击及离开页面后的过期回调应受保护。真实 Tauri 剪贴板和三工具整体范围另行验收。

I108 实施结果：已接通类型化 API、主窗口命令、Application Service 和 Codex 轮次选择；后端读取完整已索引快照，核对来源和唯一原生边界，保留区间内无 turnId 的系统事件，拒绝倒序及同 ordinal 不同原始事件。现有会话详情使用第三方 shadcn/ui 和主题令牌，增加明确轮次复制入口、完整已索引会话文案及同步重复提交/过期回调保护。新增 4 项复制测试通过；会话相关 85 项回归中 81 通过、4 原生隔离测试按条件忽略。Windows 真实 Codex 0.162.1 在隔离 CODEX_HOME 和本机合成上游产生两轮日志，经正式索引/复制服务验证单轮边界、系统事件、正文与完整会话；并未调用真实账号。浏览器 API/剪贴板替身检查分页/筛选、错误、拒绝、重复点击、切换/卸载、两工具隐藏入口和四种主题/宽度通过；本地 TypeUI Fundamentals 用于范围说明、反馈、键盘焦点及 44px 控件，无远端 TypeUI MCP 调用。前端构建及格式检查通过；原生测试文本计数错误和浏览器夹具焦点/动画时机错误均记录后修正重跑。16 MiB 只限制最终复制产物，不声明峰值内存有界；既有单事件复制和下载出口未因此取得新的凭据前后复核保证。真实 Tauri/系统剪贴板、Claude/Gemini 完整轮次和跨平台仍未验证或未完成，S7 保持未完成。见[完整轮次复制](验证/2026-10-18-完整轮次复制.txt)。

I84 Hermes记忆发现路径修正（2026-10-18，实施责任：Agent Dock开发，S13）：固定Hermes `v0.22.2`源码和官方文档确认每个独立 home 的记忆文件为`<HERMES_HOME>/memories/MEMORY.md`和`USER.md`；默认 home 为`~/.hermes`，命名 profile 为`~/.hermes/profiles/<name>`，运行时通过`HERMES_HOME`选择当前 profile。只读发现现优先解析绝对`HERMES_HOME/memories`，未设置时回退到当前用户默认`~/.hermes/memories`，兼容旧契约模板但不接受相对路径；不递归扫描、不推断其他profile、不创建文件，版本和目标归属未知时继续只读。证据来自固定 release 的 `hermes_constants.py`、`website/docs/user-guide/features/memory.md`、`website/docs/user-guide/profiles.md`，以及[Hermes记忆发现路径验证](验证/2026-10-18-Hermes记忆发现路径.txt)。生产写入、操作pending、加密恢复点及冲突恢复不属于本次完成范围。

I87 Hermes profile 只读路径隔离（2026-10-18，实施责任：Agent Dock开发，S13）：`platform/tool_paths.rs` 将记忆目录解析为 `HERMES_HOME/memories`，保留默认 `USERPROFILE/.hermes/memories` 回退；绝对路径校验阻止相对环境变量。Hermes 记忆读取、哈希和符号链接检查沿用同一 profile 根目录，不跨 profile 递归或合并文件。固定 release 源码确认 profile home 结构与记忆文件位置，Rust 定向测试覆盖默认路径和 `HERMES_HOME` profile 路径。写入仍由版本、整文件归属、pending、加密恢复点和外部冲突恢复门禁关闭，不提升 S13 整项状态。

I88 会话待完成工具调用状态（2026-10-18，实施责任：Agent Dock开发，S4）：唯一调用 ID 已核实但当前索引事件中没有后续结果时，步骤摘要保留调用并显示“等待工具结果”；不生成成功结果，也不将结果先于调用的事件倒序配对。结果显式标记 `error`、`failed`、`cancelled` 或 `canceled` 时作为失败展示。Node 边界验证覆盖单个未完成调用、结果先到和取消结果，`npm run build` 通过。该只读摘要无法区分工具仍在运行、原日志截断或运行已取消，也没有会话轮次结束时间线，因此不能据此表述真实运行状态；完整轮次与取消契约、真实桌面交互仍未完成，S4 保持未完成。证据见[会话显式工具步骤验证](验证/2026-10-18-会话显式工具步骤.txt)。

I89 路由退出准备串行化与意图重试（2026-10-18，实施责任：Agent Dock开发，R10）：`AppService::prepare_close` 在准备直连恢复和停止 Axum 期间持有 `RoutingRuntime.control_gate`，与路由启停/接管的控制序列化。`prepare_routing_shutdown` 只在数据库当前仍有 routing/aggregation 绑定时更新 `routing.restore_modes`；关闭失败后绑定已恢复 direct 的重试不会将先前路由意图覆盖为空。重开 SQLite 的重复准备测试及真实临时回环监听的 Application 关闭测试通过。此项不开放 `routing=unverified` 的 Codex 原生投影；真实 Tauri 窗口退出、强制退出产品流程、原生接管跨重启恢复仍未验证/完成，R10 保持未完成。证据见[路由关闭重试与控制串行化](验证/2026-10-18-路由关闭重试与控制串行化.txt)。

I90 用量趋势未知值视觉区分（2026-10-18，实施责任：Agent Dock开发，U3）：`usage-visualization.tsx` 的选中指标对 `null`/缺失值显示基线空心虚线标记，标题提示未知；已知零值保留实心细柱。图下注明空心虚线不表示零，避免把样本缺失误读为零用量。`npm run build` 与 `git diff --check` 通过；本轮未做真实 Tauri 数据和屏幕阅读器端到端验证，U3 保持未完成。证据见[用量趋势未知值呈现](验证/2026-10-18-用量趋势未知值呈现.txt)。

I91 用量趋势失败率与缓存命中率（2026-10-18，实施责任：Agent Dock开发，U2/U3/U5）：趋势 API 增加终态样本数、缓存有效样本数、失败率和缓存命中率；在线请求明细与 UTC 日归档合并查询按统一分母计算，归档缓存有效样本由已知输入与缓存读取 Token 的尝试数累计。前端趋势选择器、百分比柱图标题和逐日表展示两个比率及样本数，未知值保持“未知”。定向 `cargo test --lib usage_` 30 项通过，`cargo fmt --check` 和 `npm run build` 通过；真实 Tauri 数据、归档前后桌面端交互和真实会话数据源仍未验证，U2/U3 保持未完成，U5 保持已完成但未验证。证据见[用量趋势失败率与缓存命中率](验证/2026-10-18-用量趋势失败率缓存命中率.txt)。

I92 Codex 显式轮次步骤聚合（2026-10-18，实施责任：Agent Dock开发，S4）：当原生事件带有已解析的明确 turnId 时，步骤摘要按轮次优先聚合其中的文本、多个工具调用和结果；工具调用结果仍按唯一调用 ID 与原始序号关联，无 turnId 的事件保持原保守分组。轮次内待完成调用会标记等待结果，失败标记沿用原始失败事件。`node scripts/verify-session-steps.mjs` 覆盖同轮多调用/混合文本/失败结果和同轮待完成调用，脚本与 `npm run build` 通过。Claude/Gemini 完整轮次边界、运行态取消语义及真实 Tauri 交互仍未验证，S4 保持未完成。证据见[会话显式工具步骤验证](验证/2026-10-18-会话显式工具步骤.txt)。

I93 本地 Skill ZIP 路径规范等价冲突检查（2026-10-18，实施责任：Agent Dock开发，M10）：安全冲突键使用 Unicode NFC 规范化后的小写路径，覆盖规范等价文件名及目录别名；暂存和发布仍使用归档中的原始 UTF-8 相对路径。新增两个真实 ZIP 夹具，Skill ZIP 定向测试 13 项通过，`cargo fmt --all -- --check` 与 `git diff --check` 通过。跨平台文件系统名称语义、macOS/Linux 发布、真实桌面文件选择和 GitHub 网络仍未验证，M10 保持未完成。证据见[Skill ZIP Unicode 路径冲突验证](验证/2026-10-18-SkillZIPUnicode路径冲突.txt)。

I94 会话删除范围并发保护（2026-10-18，实施责任：Agent Dock开发，S9）：删除预览生成 `scopeSha256`，摘要覆盖范围类型及有序会话 ID、源路径和消息数；确认请求携带该摘要，Repository 在 SQLite 删除事务内重算，范围改变则返回冲突并回滚事务。新增回归覆盖源文件范围预览后同源新增会话，旧摘要执行被拒绝且原有和并发会话均保留。当前删除只涉及 SQLite 会话/消息索引，源文件范围会重置扫描游标；不删原始日志、`config/sessions/` 缓存、`request_logs` 用量或去重映射。`cargo test --offline --lib session_delete_has_explicit_index_scope_and_preserves_usage_logs --quiet`、`cargo fmt --all -- --check` 和 `npm run build` 通过。真实 Tauri 确认流程、生产工具日志重扫以及 D14 的原始文件/缓存/统计删除和部分失败策略仍未验证或待决；S9 保持“已完成但未验证”。证据见[会话删除范围并发保护](验证/2026-10-18-会话删除范围并发保护.txt)。

I95 会话用量按默认模型价格计费（2026-10-18，实施责任：Agent Dock开发，U4）：会话用量首次入库时，仅以契约已核实的请求模型查询全局默认价格，不从无归属依据的会话推断 Provider 或应用 Provider 覆盖价；请求模型、价格版本、四类 Token 和纳美元金额/未计价原因一并写入同一索引事务。累计语义请求更新时按原价格快照对最新完整 Token 值重算；无有效快照的历史记录不按当前价格追溯补算，缺少模型、任一必要 Token 类别或价格仍显示未计价。会话索引定向 16 项、计费定向 6 项及完整 Rust 库回归 916 项通过/21 项忽略/0 失败，`cargo fmt --all -- --check`、`git diff --check` 通过。Provider 归属、Claude/Gemini 所有原生计价字段及桌面/真实生产会话仍未完整验证，U4 保持未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I96 会话价格贯通归档验证（2026-10-18，实施责任：Agent Dock开发，U4）：新增隔离原生日志索引→默认模型计价→summary/detail/trend→日汇总刷新→过期明细归档闭环测试。归档前后 summary 和 trend 的逻辑请求数、38 纳美元费用及未计价状态保持一致；过期明细删除，`usage_dedup` 保留，重复归档不重复累加。`cargo test --offline --lib session_usage_cost_survives_daily_refresh_and_expired_archive --quiet` 通过；真实生产会话、桌面及跨平台仍未验证，U4 保持未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I97 Codex 原生会话计价贯通（2026-10-18，实施责任：Agent Dock开发，U4）：新增 Codex v3 主会话契约夹具经 `SessionIndexService::index_native` 正式解析、归一化和索引后计价的回归测试，确认请求模型来自 `turn_context.model`，用量为普通输入 6、输出 3、缓存读取 4、缓存写入 0；隔离默认价快照对应金额 31 纳美元，Provider 保持未知且无覆盖项。`cargo test --offline --lib codex_native_session_usage_is_priced_from_normalized_request_model -- --nocapture` 1 项通过。该夹具验证解析器到计价的代码路径，不等于真实 CLI/账号数据核验；其他工具计量、生产数据和桌面仍未验证，U4 保持未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I98 Gemini 原生会话缺失计量保持未计价（2026-10-18，实施责任：Agent Dock开发，U4）：Gemini v4 主会话契约夹具经正式 `index_native` 解析出两条模型和用量记录；原生日志没有 cache-write Token 字段，计价明细保持 `cache_write_tokens=NULL`、`cost_nano_usd=NULL`，快照原因是 `unknown_usage`，未将缺失类别推断为零。`cargo test --offline --lib gemini_native_usage_without_cache_write_count_remains_unpriced -- --nocapture` 1 项通过。该夹具只验证缺值安全边界，不证明真实 CLI 用量完整或 Gemini cache-write 口径，U4 保持未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I99 Claude 原生会话不以响应模型替代请求模型（2026-10-18，实施责任：Agent Dock开发，U4）：Claude Code v3 主会话契约夹具经正式 `index_native` 解析出两条 `actual_model` 和用量记录，但该格式未提供已核实的请求模型。即使数据库含对应默认模型价格，明细仍保留 `requested_model=NULL`、`pricing_model=NULL`、`cost_nano_usd=NULL`，快照原因为 `missing_pricing_model`。`cargo test --offline --lib claude_native_response_model_is_not_used_as_unverified_request_model_for_pricing -- --nocapture` 1 项通过。该夹具证明不会把响应模型误作请求模型计价，不核实真实账号或桌面，U4 保持未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I100 原生会话计价回归全量 Rust 库套件（2026-10-18，实施责任：Agent Dock开发，U4）：在 I97-I99 增加 Codex/Gemini/Claude 原生计价边界后运行 `cargo test --offline --lib --quiet`，941 项中 920 通过、21 忽略、0 失败（135.62 秒），包含三项新增回归。前端 `npm run build` 通过，主 chunk 约 599 kB 并有 Vite 体积提示；这不影响构建成功，但后续仍需优化拆分。此结果只验证本地测试套件和生产构建，不替代真实 CLI、账号、Tauri 桌面或跨平台验收，U4 仍未完成。证据见[会话用量默认模型计价](验证/2026-10-18-会话用量默认模型计价.txt)。

I85 会话工具调用步骤摘要（2026-10-18，实施责任：Agent Dock开发，S4）：`src/lib/session-steps.ts` 按 Claude `id`/`tool_use_id`、Codex `call_id` 及 Gemini `toolCallId` 关联唯一的一次 tool_call 与一个或多个 tool_result；Gemini 带稳定调用 ID 的错误事件也作为失败结果配对。关联只用于摘要锚点，不重排或改写原始事件。具有相同明确 `turnId` 的事件仍可聚为轮次；重复调用 ID 不配对。失败标志只读取 `error` 事件、`is_error=true` 或受限失败状态，不推断无结果调用成功。独立 Node 边界脚本验证三工具的成功/失败调用结果、Claude 调用与结果被文本隔开、Codex 显式调用 ID/turn ID、重复 ID 歧义及结果先于调用；前端生产构建通过。完整三工具轮次协议、运行中的部分结果/取消语义及真实桌面交互仍未完成，不提升S4整项状态。证据见[会话显式工具步骤验证](验证/2026-10-18-会话显式工具步骤.txt)。

I86 用量输出速率一致性（2026-10-18，实施责任：Agent Dock开发，U3）：在 §13.3 明确完整请求速率样本以最终尝试维度和 UTC 日期归属，输出 Token 累加所有已知尝试、计时只取逻辑请求完整耗时、任何尝试用量未知即排除样本。`repository/usage_repository.rs` 的在线摘要、日趋势、滚动汇总及过期归档采用同一口径，避免重试请求在实时统计和归档后出现不同速率；补充跨 Provider 重试归属最终尝试维度的回归覆盖。定向 `cargo test --lib usage_` 30 项通过；全量 `cargo test --lib` 912 项通过、21 项按既定外部环境约定忽略、0 失败；`cargo fmt --check` 与 `git diff --check` 通过。其他数据源完整计时依据、桌面端和跨平台验证仍未覆盖，U3 整项保持未完成。证据见[重试输出速率归档一致性](验证/2026-10-18-重试输出速率归档一致性.txt)。

### 20.3 决议与依赖核实记录

I372 D04 局部决议（2026-11-09，责任：Agent Dock 开发）：按§11.3合同接通 Gemini 入站到 Messages 上游 SSE 的文本和自定义函数子范围，外部字段依据沿 I362 已固定并核对摘要的官方SDK及 I368/I369 Google 摘录。本轮地区限制页面不作为字段证据；合成上游只证明内部协议/生命周期行为，不授予真实账号、SDK/CLI、系统密钥链、正式工具接管、多方法契约或跨平台资格。输入/输出/失败结果与预算已登记，未映射语义继续返回稳定错误；验收结果另记。

每项决议记录：编号、责任人、结论、依据、适用工具／平台／依赖版本、核实状态、影响章节和验收条目；未能获取依据时标注待核实。平台 WebView 与运行依赖、`keyring` 后端、skills.sh、models.dev 和账号接口均需按实际版本核实，不因写入选型表就视为可用。阶段 0 额外记录契约文件路径、夹具路径、威胁模型结论、门禁解除时间和对应提交；证据失效或工具升级时门禁自动恢复，旧契约只能继续只读解析，不能沿用写入权限。

准确依赖版本在工程建立后由锁文件和工具链配置固定；当前目标路径不是现有文件证明。决议更新时同步三份文档的引用和能力矩阵，需求编号及原开发优先级保持不变。

外部证据记录如下。源码参考只能证明对应提交中的实现事实，不能替代目标工具版本的官方兼容性确认；官方页面抓取返回 403 的内容不计为已核实证据。

| 编号 | 已观察事实 | 证据 | 状态与边界 |
| --- | --- | --- | --- |
| D09（I378 子范围） | 带原操作精确暂存资格的扫描先核对实际普通类型/大小/摘要再排除业务预算，复用原扫描核心；10000文件/20000条目、64MiB业务、长私有暂存及实际大目录重开续交已有证据 | §12.4 I378、§20.2 D09 I378；[项目 Skills 暂存扫描预算](验证/2026-11-10-项目Skills暂存扫描预算.txt)，无新工具资格/IPC | Windows隔离真实文件/SQLite/ADBK/内存凭据，同一程序4线程285通过/0失败/4忽略，大目录专项前轮通过；默认并发三项失败独立复现通过但原因未定位，真实CLI/密钥链/Tauri/跨平台及全部整项状态保持 |
| D09（I377 子范围） | 严格Skill逻辑身份沿既有512字节/32段/单段240相对路径预算，普通配置ID仍限160；最大路径的更新备份、禁用再启用、原ID续交及删除回滚已串通，索引/密钥/信封身份保持 | §12.4 I377、§20.2 D09 I377；[项目 Skills 长路径恢复点](验证/2026-11-10-项目Skills长路径恢复点.txt)，沿I124～I126显式根及I37原语，不新增工具资格 | Windows隔离真实文件/SQLite/ADBK/内存凭据，相关266通过/0失败/1忽略及生产检查通过；仅替代旧超160逻辑ID备份限制，真实CLI/系统密钥链/Tauri/跨平台及其他门禁保持，全部77项整项状态保持 |
| D09（I374 子范围） | 已有固定显式目录内，项目 Skill 独立空归属、禁用/删减/再启用、历史首写点核验和缺失/空文件续交接通；Windows 按既有规范路径统一身份，本操作精确且摘要一致暂存不进入业务归属 | §12.4 I374、§20.2；[项目 Skills 禁用与恢复](验证/2026-11-09-项目Skills禁用与恢复.txt)，外部版本依据沿I124～I126，本轮不新增外部资格 | Windows隔离真实文件/SQLite/内存凭据，相关回归161通过及生产检查通过；真实CLI/系统密钥链/Tauri/跨平台未验证，目录整体缺失、历史索引迁移、大目录含暂存超预算等未完成，全部77项整项状态保持 |
| D09（I375 子范围） | 缺失父目录只读计划以最近真实祖先确定身份；预览/锁不建目录，Skills确认并登记pending后才创建并复核；禁用不重建，目录清理后原ID续交；嵌套恢复点逻辑ID严格校验 | §9.5、§12.4 I375、§20.2 I375、§22.8；[项目 Skills 缺失目录发布与恢复](验证/2026-11-09-项目Skills缺失目录发布与恢复.txt)，外部版本依据沿I124～I126，不新增工具资格 | Windows隔离真实文件/SQLite/内存凭据，相关257通过/0失败/1忽略及生产检查通过；仅替代I374父目录缺失的固定显式子范围，非ASCII缺失目录、真实CLI/系统密钥链/Tauri/跨平台与其他限制保留，全部77项整项状态保持 |
| D09（I376 子范围） | 从已核验冻结意图读取精确after存在状态与逻辑身份，项目Skill删除后从本次ADBK恢复原文/父目录，整组准备后才移除新增文件；原ID续回滚及永久方向保持，意图读取按既有文件预算完整核对 | §12.4 I376、§20.2 I376；[项目 Skills 删除回滚](验证/2026-11-09-项目Skills删除回滚.txt)，沿I124～I126固定外部范围，无新增IPC/工具资格 | Windows隔离真实文件/SQLite/ADBK/内存凭据，相关262通过/0失败/1忽略，生产检查通过；真实CLI/系统密钥链/Tauri/跨平台、Unix执行位及其他限制保留，全部77项整项状态保持 |
| D04（I373 子范围） | 官方 Chat SSE 顶层 obfuscation 为默认可能出现的可选字符串；原生保留、Gemini转换接受且不混入正文/工具/用量，非字符串和原始超限拒绝 | §11.3 I373、§20.2；[Chat流式填充兼容](验证/2026-11-09-Chat流式填充兼容.txt)、[OpenAI Docs索引摘录](验证/2026-11-09-Chat流式填充字段依据.json)，直接页面403不计成功读取 | Windows本机新增6项协议单元、2项TCP回环及169项相关回归通过；生产检查及格式检查通过。Messages跨协议SSE起始用量冲突继续待决；正式工具、真实账号/SDK/CLI、系统密钥链及跨平台资格不提升 |
| D04（I370 子范围） | 在 I368 SSE 方法及 I369 字段依据内实现 Gemini→Chat Completions SSE；实时文本、并行函数参数有界收集、真实 EOF 终态、原生独立计量及坏尾拒绝 | §11.3 I370、§13.3；[Gemini 到 Chat SSE 验证](验证/2026-10-30-Gemini到Chat-SSE路由.txt)；外部依据沿 I368/I369 留存摘录，本轮无新增外部抓取 | 本机新增9项协议单元、5项TCP回环和132项相关回归通过；仅替代 Gemini→Chat SSE 未完成描述。Responses/Messages 上游的 Gemini 跨协议流式、正式CLI/多方法契约未完成；真实账号/SDK/系统密钥链/跨平台未验证，不解除正式工具或77项整项门禁 |
| D04（I372 子范围） | 固定官方SDK明确Messages文本/input_json_delta、块生命周期、累计计量及stop语义；已接通Gemini→Messages SSE文本/自定义函数转换及EOF终态 | §11.3 I372、§13.3；[Gemini 到 Messages SSE 验证](验证/2026-11-09-Gemini到Messages-SSE路由.txt)、[固定SDK字段摘录](验证/2026-11-09-Gemini到Messages-SSE字段依据.json) | Windows本机新增10项协议单元、5项TCP回环及161项相关回归通过；仅替代旧Gemini→Messages SSE限定子范围未完成描述。真实账号/SDK/CLI、系统密钥链/跨平台未验证，正式CLI/多方法契约/凭据投影等未完成，全部77项整项资格不提升 |
| D04（I371 子范围） | 在 I368 SSE 方法及 I369 字段依据内实现 Gemini→Responses SSE；文本实时输出、并行函数参数有界收集、真实 EOF 终态、原生独立计量及快照/坏尾拒绝 | §11.3 I371、§13.3；[Gemini 到 Responses SSE 验证](验证/2026-10-30-Gemini到Responses-SSE路由.txt)、[Responses SSE字段依据](验证/2026-10-30-Gemini到Responses-SSE字段依据.json) | 本机新增9项协议单元、5项TCP回环和14项定向回归通过；仅替代 Gemini→Responses SSE 未完成描述。Messages 上游的 Gemini 跨协议流式、正式CLI/多方法契约未完成；真实账号/SDK/系统密钥链/跨平台未验证，不解除正式工具或77项整项门禁 |
| D04（I369 子范围） | Google discovery 与 OpenAI function-calling 官方页面明确函数关联、Schema和strict=false边界；已实现 Gemini generateContent 到三种上游普通JSON、保序工具转换及原生独立计量 | §11.3 I369、§13.3；[官方字段摘录](验证/2026-10-30-Gemini跨协议JSON字段依据.json)、[跨协议JSON验证](验证/2026-10-30-Gemini跨协议JSON路由.txt) | 本机协议/TCP回环及118项相关回归通过；仅在限定JSON子范围替代旧入站跨协议未完成描述。跨协议SSE/正式CLI接管/多方法契约未完成，真实账号/SDK/CLI/系统密钥链/跨平台未验证，不解除正式工具或整项门禁 |
| D04（I368 子范围） | Google streamGenerateContent discovery 与固定 python-genai v1.47.0 确认原生方法、alt=sse、data JSON 及空 finishReason；同协议 SSE、EOF 终态和独立最终快照已实现 | §11.3 I368、§13.3；[官方方法摘录](验证/2026-10-30-Gemini-Native-stream-discovery.json)、[固定SDK摘录](验证/2026-10-30-Gemini-Native-stream-sdk.json)、[原生 SSE 验证](验证/2026-10-30-Gemini原生SSE入站路由.txt) | 本机协议/回环 HTTP 及105项相关回归已验证；多方法工具契约、入站跨协议及正式CLI接管未完成，真实账号/SDK/CLI/系统密钥链/跨平台未验证，正式工具路由资格不变 |
| D04（I367 子范围） | Google v1beta discovery 明确 generateContent 路径、Content/Part、终态及 UsageMetadata；已实现 Gemini Native 同协议 JSON 入站、完整校验后原字节发布和独立未知计量 | §11.3 I367、§13.3；[官方方法/schema摘录](验证/2026-10-30-Gemini-Native-generateContent-discovery.json)、[原生 JSON 入站验证](验证/2026-10-30-Gemini原生JSON入站路由.txt) | 本机协议/回环 HTTP 子范围已验证；结构化输出字段说明歧义与模型兼容继续待核实，原样字段不代表全部 schema 特性支持；原生 SSE/跨协议未完成，真实账号/SDK/CLI/系统密钥链/跨平台未验证，正式工具路由资格不变 |
| D03/D07/D09（I115 子范围） | Windows Claude Code 2.1.220 显式目录既有 CLAUDE.md 完整标记区域的正文被真实 CLI 加载，禁用后移除且区外原字节保留；正式服务、安全发布和系统密钥链联合验证通过 | 契约 v5、scripts/verify-claude-prompt.mjs、[Prompt 原生同步](验证/2026-10-19-Prompt原生同步.txt) | 仅此固定目标；HTML 注释不会进入上游请求，模型遵循/真实账号/其他工具、默认或新建路径、Tauri/跨平台未验证，M8/T14 整项未完成 |
| D09（I63 内部基础） | 多格式目标全部准备/fsync 后才发布；部分发布不重算；全组恢复基线事务与回滚重入已有真实文件/SQLite/ADBK 证据 | `config/writer/group.rs`、`repository/config_operation_repository.rs`、`application/tool_service.rs`、16 项 `tests/config_group.rs`，见 I63 证据 | 单文件生产链已复用并有原生回归；Gemini 多文件 Application、正式认证协调/系统密钥链联合链及跨平台仍待完成或验证，不授予额外写入资格 |
| D13（I62 子范围） | Windows npm 入口集合按 `.cmd` 唯一发现；路径别名去重、真实独立入口保持 duplicate；挂起绑定 Job 后恢复，超时/父退出回收 Node 后代 | Microsoft Job Objects、Process Creation Flags、Thread32First、ResumeThread；精确 Gemini 0.64.0 包及原生联合脚本，见 I62 证据 | Windows 发现与只读版本进程有证据；展示路径仅用于人工核对，未知渠道/最新版本不推断；Unix 生命周期、安装升级、WSL 归属和完整跨平台 D13 未完成 |
| D03/D04/D07/D09（I61 部分基础） | Windows Gemini CLI 0.64.0 自动读取隔离用户 `.gemini/.env`；原生模型/Key/后缀与继承、项目覆盖已观察，认证冲突请求前拒绝 | 官方 authentication/configuration HTTP 200，精确 npm 包、正式只读契约 v2、`verify-gemini-native.mjs`，见 I61 | 只读字段查看已接入；内部 dotenv 格式发布验证不解除 Gemini 写入、系统密钥链联合链路或路由资格门禁 |
| D03/D04/D07/D09（I64 子范围） | Windows Gemini CLI 0.64.0 的用户 .env/settings.json API Key 直连、双文件恢复/绑定提交与原生模型/认证读取已验证 | 官方认证/配置文档、npm 精确包代码、正式契约 v3、verify-gemini-native.mjs；见 [Gemini 双文件原生直连](验证/2026-10-18-Gemini双文件原生直连.txt) | 仅已有用户双文件/Gemini Native/API Key；严格 JSON、认证保护和更高层覆盖边界按 I64，其他版本/平台/OAuth/路由/初始化与整项门禁不扩大 |
| D03/D04/D07/D09（I60 子范围） | Windows Codex 0.162.1 的自定义 Responses Provider、Bearer 原生字段和 `/responses` 后缀已由真实 CLI 观察；系统密钥链、生产配置发布与恢复点已验证 | 有效 OpenAI 签名的本机可执行文件 SHA256、固定原生 TOML、正式契约 v2、`verify-codex-native.mjs`，详见 I60 | 基于精确版本原生观察，官方页面 403 未计为已读证据；仅已有用户配置/API Key 直连，其他工具/平台/认证及路由门禁继续保留 |
| D03/D04/D07/D09（I59 子范围） | Windows Claude Code 2.1.220 的用户 settings env 直连字段、模型与 API Key 请求匹配；系统密钥链、首次/操作恢复点、原子发布与 SQLite 提交，以及重复来源拒写已验证 | 官方 settings/env-vars/model-config/llm-gateway-rollout；正式契约 v2、固定原生夹具、`verify-claude-native.mjs`，详见 I59 证据 | 仅已有用户配置的 Anthropic Messages + API Key；按精确版本和 Windows 限定开放直连，不解除其他能力/工具/平台或整体阶段 0 门禁 |
| D03 | Codex 默认配置目录为用户目录下 `.codex`，可由 `CODEX_HOME` 覆盖；配置使用 `config.toml`、`[model_providers.<id>]`、`base_url` 和 `wire_api`。Hermes 参考配置仍按 cc-switch 读取 `~/.hermes/config.yaml`；官方在线 Memory System 文档另声明默认 `MEMORY.md`、`USER.md` 位于 `~/.hermes/memories/`，且按 profile 隔离。 | Context7 `/openai/codex` 源码参考；cc-switch 提交 `51ac86f1c59abfefabadebd05ec5a5415b8ad72c` 的 `codex_config.rs`、`hermes_config.rs`；Hermes 官方在线文档 `https://hermes-agent.nousresearch.com/docs/user-guide/features/memory` 和 v0.22.2 release `https://github.com/NousResearch/hermes-agent/releases/tag/v0.22.2`，详见I84 | Hermes 在线记忆文档未绑定发行版本，本机无Hermes CLI；目前只将记忆默认目录作为只读发现路径，profile、目标版本和可写字段仍须固定版本夹具核实 |
| D04 | Codex 参考实现声明 `wire_api = responses/chat`；cc-switch 路由实现包含 `/v1/messages`、`/chat/completions` 和 Gemini `/v1beta/*path` 等原生协议路径。 | Context7 `/openai/codex`；cc-switch `proxy/server.rs` 同一提交 | 仅证明参考实现存在；具体流事件、工具调用、Thinking、图片和错误字段仍须目标版本夹具或官方依据 |
| D04 | 官方 Chat Completions 文档索引确认普通/流式对象、全请求尾 usage、缓存/推理细分、`[DONE]` 和中断可能缺用量；同协议有界观察、终态与整数费用回归夹具按 §11.3 和 §13.3 定义。 | Context7 官方 API 参考索引；具体页面、字段、边界见 §11.3 和 §13.3 和 路由计费验证记录，夹具在 `contracts/fixtures/openai_chat_usage/` | 直接官方页面仍返回 403，未使用真实账号；不构成 D04 四协议或生产工具门禁解除 |
| D08 | cc-switch 为不同协议提供不同路径和转发逻辑，不能据此推导 Agent Dock 所有工具共用最终 URL。 | cc-switch `proxy/server.rs`、`proxy/forwarder.rs` 同一提交 | 参考实现；Agent Dock 路由合同以 `route_path_strategy` 和工具契约为准 |
| D10 | cc-switch 有上游转发和错误映射实现，错误体透传语义与 Agent Dock 的脱敏要求不同。 | cc-switch `proxy/forwarder.rs`、`error_mapper.rs` 同一提交 | 仅作流程参考；Agent Dock 必须使用本方案的稳定错误码、结果未知和脱敏规则 |
| D10／I11 | 锁定 reqwest 0.12.28 的 is_connect 追溯 hyper-util 0.1.21 的 Connect 错误；reqwest 默认可能重试部分协议 NACK，retry(never) 可禁用。 | Cargo.lock；本地 registry 的 reqwest `src/error.rs:147`、`src/retry.rs:85`、`src/async_impl/client.rs:1398`，hyper-util `src/client/legacy/client.rs:1684`；本机真实 HTTP/TLS/TCP 测试见 安全重试验证记录 | 依赖实现证据和隔离契约测试；未构造 HTTP/2 NACK 实网场景，不是生产工具、真实账号或跨 Provider HTTP 状态码重放资格证明 |
| D17／I13 | 本地有界队列、整批事务确认、生产者/探测生命周期及 active/hasGap 标记已接入真实路由管线。 | §5.2 和 §11.4；`src-tauri/src/tests/routing_log.rs` 的 10 项真实 SQLite 测试、既有 HTTP/SSE 路由回归；日志队列验证记录 | 内部实现证据；未使用真实账号，未验证桌面交互和完整应用退出，不宣称异常退出零丢失或生产门禁解除 |
| D07 | 当前没有足够外部证据确认跨平台密钥链后端、XChaCha20-Poly1305 信封和恢复口令协议的组合可直接复用。 | 本方案第 22.9 节设计；尚无目标平台验收证据 | `unverified`；加密实现和恢复夹具完成前保持写入门禁 |
| D09 | Windows 已按 I34 实现本地固定磁盘的公共命名内核对象、私有 DACL 及进程退出释放；macOS/Linux 公共锁域、真实共享卷和完整别名语义仍缺少跨平台证据。 | Microsoft CreateMutexW、Kernel Object Namespaces、Synchronization Object Security and Access Rights、GetDriveTypeW 官方页面；来源和实际测试见[Windows 跨副本目标锁](验证/2026-10-17-Windows跨副本目标锁.txt) | Windows 限定范围已有隔离证据；D09 整体仍为 `unverified`，不解除外部工具写入门禁 |
| D16 | 当前没有足够外部证据确认各工具凭据槽位、OAuth 刷新并发和路由资格语义。 | 本方案第 6～7 节设计；尚无目标工具版本夹具 | `unverified`；资格未知时禁止路由和聚合 |
| D12／I08 | models.dev 的公开 API 含来源 Provider 和原生模型 ID；README 明确固定四类 cost 为美元/百万 Token。同模型跨来源可有不同价格，且存在复杂计价字段与尾随空格的显示名称。 | `https://models.dev/api.json`、仓库 `dev/README.md`；公开响应哈希、固定夹具与真实下载测试见 §5.3.4 和 §20.2、models.dev 验证记录 | 固定格式导入合同已核实；复杂计价保持明确不兼容，不据此宣称 D12 所有格式或 U10 全部完成 |

依赖版本以锁文件和工具链配置为准，业务交付状态以需求规格第 9.3 节引用的记录为准。

I172（Skills 批量任务历史，2026-10-21，M11，编码前合同）：在既有 /skills/updates 页面提供 SQLite 持久任务历史，不依赖当前 Skills 分页。主窗口只读 skill_update_list 接受 cursor（可选 UUID v4）、limit（1～50）和 pendingOnly；只列 skill_install/app、owner_id 为空且带 check/apply 批次标识的记录，排除单安装和清理。按不可变 created_at、operation_id 同时降序做 keyset 分页，同一事务核对游标归属和逐项 I171 原状态合同；坏记录返回明确错误，不伪装为空列表。游标已转为终态仍可继续 pending 分页；新任务不会挤入已有后页，刷新返回首页。列表不发网络、不恢复任务，不更改 operation 或工具文件。界面区分空、加载和失败，分页失败保留已读项并可重试，过期请求不混入新筛选；原 ID 打开与新建均经过现有 busy/草稿离页保护。验收至少覆盖同时间排序、续页插入、重启、旧终态、归属/非法游标、损坏拒绝、筛选与导航保护；真实桌面和跨平台未验证不提升整项。

I172 实施结果（2026-10-21）：新增历史查询DTO与主窗口 skill_update_list，Repository 同事务keyset分页并共用I171原状态校验，稳定创建时间排序、终态游标续页、旧收据只读、损坏批次拒绝；前端独立懒加载历史组件接入既有 /skills/updates，保留未保存与提交导航保护。最终更新17项（含新增历史4项）和恢复13项通过；浏览器替身历史11组、原更新16组、边界10组与16组视觉检查通过。真实Tauri/公网更新联用、完整无障碍和跨平台未验证，M11整项不提升。详细结果见验收记录及[Skills批量任务历史](验证/2026-10-21-Skills批量任务历史.txt)。

I173 实施结果（2026-10-21）：修复现有 Hermes 独立页的缺失文件编辑和保存隐式重读，接入明确确认、冻结原请求、原ID持久收据核验及工具恢复导航；读取响应正文哈希、提交响应身份及状态均核对，未知结果不自动重发。后端在主窗口命令后按既有分层执行共享凭据安全检查、三类锁、发布前复核与事务内终态复核；专用状态仅读SQLite元数据，不访问外部路径。修复共享备份路径规则与 Hermes 公开路径不兼容导致的已有文件保存失败，并按规范化目标隔离 profile 恢复点。隔离真实文件/SQLite/ADBK发布与数据库失败回滚、状态归属和凭据拒写测试，使用明确的版本进程和密钥链替身；浏览器正式Workspace/Router/shadcn的IPC替身9组编辑、8组只读和24组视觉检查通过。构建、离线检查和定向回归结果见[Hermes记忆编辑闭环](验证/2026-10-21-Hermes记忆编辑闭环.txt)。真实Hermes CLI/Tauri/系统密钥链联用、完整无障碍、跨平台及S13/T14整项仍未验证或未完成；不把I141历史平台单文件测试误记为Service已有文件发布成功。

## 21. 核心验收标准

唯一验收入口为[需求规格说明书第 9 章](需求开发.md#9-验收与需求追踪)。第 9.1 节维护整体闭环标准，第 9.2 节逐项覆盖全部 77 项需求，第 9.3 节规定交付状态和验证证据；本章不再复制另一份验收清单。

第 17 章是测试计划，第 18 章是待明确测量条件的性能目标，第 20.2 节维护外部能力开放前的决议与门禁，不阻塞按第 22 章进行的通用编码。测试计划、设计接口、文档检查结果均不能代替实现或真实环境验证证据。

## 22. 通用编码规范

本章规定通用类型、状态、接口、错误处理和安全默认值，实现者必须按对应合同编码。外部工具的事实（版本、路径、字段、重启要求）不能凭经验填写，必须写入工具契约文件并附源码或官方文档证据；没有证据时使用本章规定的只读／不支持行为。

### 22.1 规范性用词与未知输入处理

“必须”表示违反即为实现错误；“不得”表示禁止行为；“应”表示默认实现，确需例外时必须在代码和测试中说明；“可以”表示可选能力。所有状态字符串、命令名、错误码、JSON 字段名和数据库列名均大小写敏感，按本文拼写实现。

外部输入分为 `verified`、`unverified`、`unsupported` 和 `invalid` 四种状态：

| 状态 | 允许读取 | 允许写入 | UI 展示 |
| --- | --- | --- | --- |
| `verified` | 是 | 按契约 | 已核实能力 |
| `unverified` | 仅安全探测 | 否 | 兼容性待核实 |
| `unsupported` | 仅原始文件哈希和路径 | 否 | 不支持 |
| `invalid` | 原始字节和错误摘要 | 否 | 配置损坏或冲突 |

未定义的枚举值、缺失必填字段、超出大小限制、无法验证来源或版本的输入统一返回稳定错误，不自动降级、不创建空配置、不覆盖原文件。应用启动时只恢复 `verified` 契约对应的 pending 操作；其他操作进入 `recovery_required`。

### 22.2 固定工程边界与依赖基线

后端模块必须按下列目录实现；目录之外不得新增平行业务层：

```text
src-tauri/src/
├── commands/              # Tauri 参数解析和错误序列化
├── application/           # 用例编排、事务边界和状态机
├── domain/                # 纯业务类型、校验和状态转换
├── repository/            # SQLite 查询、迁移和事务封装
├── config/                # 工具契约、解析器和字段补丁
├── operation/             # pending、发布、恢复、幂等结果
├── backup/                # 备份、加密、校验和清理计划
├── platform/              # 路径、锁、文件、密钥链、进程
├── router/                # HTTP 入口、协议和故障转移
├── sync/                  # 快照、WebDAV、S3 和冲突处理
├── session/               # 会话扫描、解析和去重
├── lib.rs                 # Tauri Builder、Command 注册和应用状态组装
└── main.rs
```

数据库迁移放在 `src-tauri/migrations/`；工具契约和固定测试夹具放在 `src-tauri/contracts/tools/` 与 `src-tauri/tests/fixtures/`，随二进制构建打包；运行时不从用户可写目录加载契约。

依赖只允许从以下基线集合选择；同一职责不得引入第二套库。准确补丁版本写入 `Cargo.lock` 和 `package-lock.json`，升级必须同步更新本方案的核实记录。

| 能力 | 基线依赖 | 约束 |
| --- | --- | --- |
| SQLite | `rusqlite`，启用 `bundled`、`backup`，并核实 FTS5 能力 | 所有 SQL 通过 Repository；禁止业务层拼接 SQL；FTS5 未验证前不得实现无界全文 `LIKE` 查询 |
| 序列化 | `serde`、`serde_json`、`toml_edit`、`serde_yaml`、`ciborium` | 外部 JSON/YAML 必须在边界校验；备份和快照按声明格式编码 |
| Markdown | `pulldown-cmark` | 只生成 AST／文本节点；不直接渲染不可信 HTML，链接和图片按第 14.4.3 节策略过滤 |
| 异步 | `tokio`、`tokio-util` | 取消使用 `CancellationToken`，不得强行中断提交阶段 |
| HTTP | `axum`、`reqwest` | 共享 `reqwest::Client`；每次请求显式超时 |
| WebDAV XML | `quick-xml` 0.42 | 使用命名空间感知事件解析，禁止 DTD/外部实体；响应体、嵌套和条目数有界，不自行编写 XML 解析器 |
| 导出内容检查 | `aho-corasick` 1.1.5、`regex` 1.13.1 | 复用锁文件中既有版本；有界多模式匹配受管凭据及认证语法，未命中不代表任意自由内容无秘密 |
| S3 | `aws-sdk-s3`、Smithy HTTP 接口；需要通用加载器时再引入 `aws-config` | 使用官方 SDK 的 SigV4；I46 只读检查直接构建显式区域/密钥链配置、禁重试和默认凭据链，通过受限 reqwest 连接器执行签名请求；后续写入仍须独立条件提交合同，不得以普通 HTTP 冒充 AWS 认证 |
| 错误 | `thiserror` | Command 层只返回稳定 `CommandError` |
| 标识和哈希 | `uuid`、`sha2` | UUID v4；文件哈希 SHA-256 小写十六进制 |
| 版本和日志 | `semver`、`tracing`、`tracing-subscriber`、`tracing-appender` | 版本范围解析和结构化滚动日志按第 22.16 节白名单；不得引入第二套日志门面 |
| 密钥和加密 | `keyring`、`chacha20poly1305`、`argon2`、`zeroize` | 凭据正文不得进入 SQLite、日志或前端 Store |
| 文件锁 | 平台原生 API 封装 | 不使用 PID 文件判断锁占用 |
| 前端 | `React 19`、`TypeScript 6`、`Vite 8`、`react-router-dom 7`、`Zustand 5`、`lucide-react`、`Tailwind CSS 4` | 组件不得直接调用 `invoke`；版本写入 package-lock |

### 22.3 规范性领域类型

以下类型是 Rust 与 TypeScript 的共同合同。Rust 使用 `snake_case`，通过 `serde(rename_all = "camelCase")` 输出前端字段；枚举使用 `serde(rename_all = "snake_case")`。数据库值使用同一字符串。

```rust
pub enum ToolId {
    ClaudeCode, ClaudeDesktop, Codex, GeminiCli, GrokBuild,
    OpenCode, OpenClaw, Hermes, Pi, MiniMaxCode,
}

pub enum ProviderCategory { Official, Custom, Local, Preset }
pub enum AuthType { ApiKey, OAuth, CustomHeader, None }
pub enum CredentialKind { ApiKey, OAuthAccessToken, OAuthRefreshToken, CustomHeader }
pub enum RouteEligibility { Allowed, Denied, Unknown }
pub enum VerificationState { Verified, Unverified, Expired, Invalid }
pub enum ToolMode { Direct, Routing, Aggregation }
pub enum Projection { Direct { provider_id: EntityId }, Routing { route_path: String }, Aggregation { default_provider_id: EntityId } }
pub enum Protocol { AnthropicMessages, OpenAiChat, OpenAiResponses, GeminiNative }
pub enum CapabilityState { Verified, Unverified, Unsupported, Invalid }
pub enum RouteAuthMode { HeaderToken, ApiKeyToken, LoopbackUntrusted }
pub enum SyncStatus { Pending, Synced, ExternalDrift, Conflict, RecoveryRequired, Unsupported, Error }
pub enum OperationPhase {
    Queued, Preparing, Prepared, Running, Transferring, Indexing, Publishing,
    FilesPublished, Committing, Cleaning, WaitingUser, Cancelling, RollingBack,
    Completed, Failed, RecoveryRequired,
}
pub enum OperationResult { Committed, NotPublished, RolledBack }
pub enum OperationStatus { Accepted, Running, Committed, Completed, NotPublished, RolledBack, CancelRequested, Cancelled, RecoveryRequired, Failed }
pub enum OperationFileState { Planned, Staged, Published, Before, After, Missing, Conflict, RecoveryRequired }
pub enum CleanupStatus { None, Pending, Completed, Failed }
pub enum OperationKind { ConfigPublish, Credential, McpSync, PromptSync, SkillInstall, SkillSync, SessionDelete, SessionIndex, Backup, Sync, Cli, Quota }
pub enum OwnerKind { App, Tool, Provider, Mcp, Prompt, Skill, Session, Project, Sync }
pub enum RecoveryState { None, Pending, Required, Completed }
pub enum RuntimeStatus { Unknown, Listening, NotListening, ToolNotConfirmed, RestartRequired, Error }
pub enum ErrorCode {
    InvalidInput, NotFound, AlreadyExists, PermissionDenied, Conflict, PathConflict,
    UnsupportedVersion, UnsupportedFormat, ParseFailed, ExternalModified,
    BackupFailed, BackupUnavailable, KeychainUnavailable, CredentialConflict,
    LockBusy, DatabaseCorrupt, MigrationFailed, DatabaseCommitFailed,
    OperationIdConflict, OperationInProgress, RecoveryRequired, RuntimeUnconfirmed,
    RouteNotFound, RouteUnauthorized, BodyTooLarge, UpstreamTimeout,
    UpstreamUnavailable, UpstreamRejected, UpstreamResultUnknown, Cancelled, Internal,
}

pub struct EntityId(pub uuid::Uuid);
pub struct RequestId(pub String);
pub struct Revision(pub u64);
pub struct UnixMillis(pub i64);
pub struct Sha256Hex(pub String);       // 必须匹配 [0-9a-f]{64}
pub struct NormalizedPath(pub String);  // 仅由 AppPaths 生成
pub struct OperationId(pub uuid::Uuid);
```

`EntityId`、`OperationId` 序列化为带连字符的小写 UUID。`RequestId` 是边界校验后的外部或内部请求标识，长度为 1～128 个 ASCII 字符；它与表示持久化操作的 `OperationId` 不可互换。`Revision` 从 0 开始，仅在数据库事务成功提交后加 1；文件读回、运行时事件和 UI 草稿不得自行增加 revision。所有时间写入 UTC Unix 毫秒；持续时间使用非负 `u64` 毫秒。

### 22.4 统一错误合同

后端所有可预期失败都转换为：

```rust
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,       // 已脱敏、最多 512 个 Unicode 标量
    pub retryable: bool,
    pub operation_id: Option<OperationId>,
    pub details: serde_json::Value, // 只允许白名单字段
}
```

`ErrorCode` 的初始集合固定为：`invalid_input`、`not_found`、`already_exists`、`permission_denied`、`conflict`、`path_conflict`、`unsupported_version`、`unsupported_format`、`parse_failed`、`external_modified`、`backup_failed`、`backup_unavailable`、`keychain_unavailable`、`credential_conflict`、`lock_busy`、`database_corrupt`、`migration_failed`、`database_commit_failed`、`operation_id_conflict`、`operation_in_progress`、`recovery_required`、`runtime_unconfirmed`、`route_not_found`、`route_unauthorized`、`body_too_large`、`upstream_timeout`、`upstream_unavailable`、`upstream_rejected`、`upstream_result_unknown`、`cancelled`、`internal`。

新增错误码必须同时在本表、前端显示映射和至少一个失败测试中定义。底层错误文本只写入受控调试日志，Command 响应不得携带绝对用户路径、凭据、请求正文或上游原始响应。

### 22.5 数据库版本、迁移和事务边界

首个可交付数据库版本固定为 `user_version = 1`，所有当前第 5 章表和索引放入 `src-tauri/migrations/0001_initial.sql`。后续变更使用四位递增编号，例如 `0002_add_projection_contract.sql`；每个迁移文件只能改变数据库结构或迁移数据，不能访问工具文件、密钥链或网络。

启动迁移严格按以下顺序执行：取得实例写锁 → 打开数据库 → `foreign_keys=ON`、`journal_mode=WAL`、`synchronous=FULL`、`busy_timeout=2000` → `PRAGMA user_version` → Online Backup API 备份并校验 → 在单事务中执行迁移 → `PRAGMA integrity_check` → 更新 `user_version` → 提交。任一步失败都关闭连接并保留旧数据库和备份；版本高于程序时只读打开。

事务边界固定如下：

| 用例 | 同一 SQLite 事务包含 | 事务外操作 |
| --- | --- | --- |
| Provider CRUD | Provider 非敏感字段、模型、绑定引用、revision | 密钥链写入按第 6.3 节先后执行 |
| 配置发布完成 | `tool_bindings`、`tool_snapshots`、别名、`config_operation_results`、删除 pending | 文件备份、临时文件、原子发布和读回 |
| 配置恢复 | pending 阶段、恢复意图、快照和结果 | 文件读回、回滚发布 |
| 凭据轮换 | 凭据引用和 `credential_pending_operations` 阶段 | 密钥链写入、读取和旧条目清理 |
| 用量写入 | `request_logs`、`usage_dedup`、扫描游标；本机日志完整性使用 settings.routing.log_integrity，不进入同步快照 | 文件扫描和网络读取 |
| 设置更新 | 有限 SettingsPatch 涉及的 settings 键、共享 CAS 版本和幂等操作结果；全批次同一事务（见 §5.3.1 和 §14.1） | 不得同时写工具配置 |

SQLite 事务不跨越文件 I/O、密钥链、网络或用户交互；禁止持有写事务等待这些操作。所有 Repository 写操作由 `Database::transaction` 统一提交，业务层不能调用裸 `BEGIN`。

### 22.6 配置发布状态机和幂等合同

配置写入请求固定为：

```rust
pub struct ConfigWriteRequest {
    pub operation_id: OperationId,
    pub tool_id: ToolId,
    pub expected_revision: Revision,
    pub expected_file_hashes: Vec<FileHashExpectation>,
    pub intent: ConfigIntent,
    pub confirm: bool,
}

pub struct TaskCancelRequest { pub operation_id: OperationId }
pub struct ListRequest { pub cursor: Option<String>, pub limit: u32 }
pub struct SettingsWriteRequest { pub operation_id: OperationId, pub expected_revision: Revision, pub patch: SettingsPatch, pub confirm: bool }
pub struct ResourceWriteRequest { pub operation_id: OperationId, pub resource_id: EntityId, pub expected_revision: Revision, pub confirm: bool, pub intent: ResourceWriteIntent, pub patch: ResourcePatch }
pub struct BackupCreateRequest { pub operation_id: OperationId, pub target: BackupTarget, pub storage_mode: BackupStorageMode, pub confirm: bool }
pub struct SyncRequest { pub operation_id: OperationId, pub expected_revision: Revision, pub direction: SyncDirection, pub conflict_policy: ConflictPolicy, pub target: SyncTarget, pub snapshot_id: EntityId, pub confirm: bool }
pub struct ExportSnapshotRequest { pub snapshot_id: Option<EntityId>, pub include_resources: bool, pub confirm: bool }
pub struct ImportSnapshotRequest { pub operation_id: OperationId, pub preview_only: bool, pub conflict_selections: Vec<ConflictSelection>, pub confirm: bool }
```

```rust
pub struct FileHashExpectation { pub path_id: String, pub sha256: Option<Sha256Hex> }
pub enum BindingKind { Provider, Mcp, Prompt, Skill }
pub struct BindingTarget { pub kind: BindingKind, pub id: EntityId, pub enabled: bool, pub sort_order: i32 }
pub enum ConfigIntent {
    SetMode { mode: ToolMode },
    SetProvider { provider_id: EntityId },
    SetBindings { bindings: Vec<BindingTarget> },
    SyncResources { resource_ids: Vec<EntityId> },
    Restore { backup_id: EntityId },
}
pub enum ResourceWriteIntent { Create, Update, Delete, Enable, Disable, Sync }
pub enum SyncDirection { Pull, Push, Bidirectional }
pub enum ConflictPolicy { PreviewOnly, KeepLocal, ReplaceLocal, AskEach }
pub enum BackupStorageMode { Keychain, RecoveryPassword }
pub enum BackupTarget { Provider, ToolConfig, Resource, DatabaseMigration, Snapshot }
pub enum RoutingAction { Start, Stop, ResetCircuit }
pub struct OperationAccepted { pub operation_id: OperationId, pub status: OperationStatus }
pub struct OperationStatusResponse {
    pub operation_id: OperationId,
    pub operation_kind: OperationKind,
    pub owner_kind: OwnerKind,
    pub owner_id: Option<EntityId>,
    pub status: OperationStatus,
    pub phase: Option<OperationPhase>,
    pub result: Option<OperationResult>,
    pub progress_current: u64,
    pub progress_total: Option<u64>,
    pub cancellable: bool,
    pub cancel_requested: bool,
    pub recovery_state: RecoveryState,
    pub error_code: Option<ErrorCode>,
    pub files: Vec<OperationFileStatus>,
    pub revision: Option<Revision>,
    pub cleanup_status: CleanupStatus,
    pub remote_etag: Option<String>,
    pub remote_manifest_hash: Option<Sha256Hex>,
    pub runtime_status: RuntimeStatus,
}
pub struct OperationFileStatus {
    pub path_id: String,
    pub before_hash: Option<Sha256Hex>,
    pub actual_hash: Option<Sha256Hex>,
    pub after_hash: Sha256Hex,
    pub state: OperationFileState,
}
```

`ConfigIntent` 仅允许上述五种操作；Provider、MCP、Prompt、Skills 和项目切换必须转换为同一发布管线。`SetBindings` 的顺序就是发布顺序，重复 ID 或空列表按调用方约束拒绝。请求哈希只包含操作类型、工具 ID、目标资源 ID、期望 revision 和非敏感字段，禁止包含凭据正文。

I56 原生直连使用独立 `DirectProviderSelection`/`DirectProviderSwitchRequest` 边界，避免从通用文本补丁接收秘密。API Key 由后端借用密钥链内容投影，字段路径由编译期 `direct_provider_profiles` 指定；重复协议/认证组合、越界或父子重叠路径在契约解析时拒绝。现有工具绑定的第零版与尚不存在必须区分，故该独立请求以 nullable `expected_binding_revision` 表达存在性，其余 CAS 规则保持不变。文件核验后同事务提交直连绑定、工具 Provider 模型选择、`provider-direct-v1:<bindingRevision>` 文件快照、操作收据和 pending 结束；快照不代表工具实际运行健康，runtime_status 保持 unknown。无字节变化不重写文件或创建恢复点。

状态转换固定为：`preparing → prepared → publishing → files_published → committed`，或任意阶段进入 `recovery_required`；用户显式回滚使用 `recovery_required → rolling_back → rolled_back`。`not_published` 只写入 `config_operation_results`，不作为 pending phase。比较 revision 失败时 pending 保留、phase 置为 `recovery_required`，Command 返回 `conflict`。

同一 `operation_id`：

1. 只存在 pending 时返回 `in_progress` 或已记录的恢复状态；
2. 只存在结果表时返回结果并执行可重试清理；
3. 请求哈希不同返回 `operation_id_conflict`；
4. 不得创建第二份临时文件或第二次发布。

所有带 `revision` 的实体（Provider、模型、价格、凭据引用、工具／资源绑定、MCP、Prompt、Skill、项目、路由配置和别名）都使用同一 CAS 规则：请求携带读取时的 revision，服务端在事务内执行 `UPDATE ... WHERE id = ? AND revision = ?`（复合主键按完整键匹配），影响行数不是 1 时返回 `conflict`；成功提交后只递增一次并在结果和事件中返回新 revision。新对象使用 revision `0` 作为不存在版本的创建前置值，不能用 `updated_at` 毫秒时间戳替代 revision。批量写入要么在同一事务中全部成功，要么保持所有对象原 revision，并把长任务的逐步文件状态交给 `operations`。

`operations` 覆盖配置发布之外的长任务。创建任务时先写入 `accepted`，开始执行改为 `running`；产生持久化配置结果使用 `committed`，只完成索引、扫描或检查而没有配置提交的任务使用 `completed`；失败、取消或需要恢复都必须更新同一行并设置 `completed_at`（需要恢复时可为空）。服务崩溃后启动扫描 `accepted`／`running`／`cancel_requested`，按领域恢复游标、远端 ETag 和清理计划；不能依据前端是否收到事件判断完成。`task_cancel` 只接受 `cancellable = 1` 且尚未进入不可中断边界的操作，否则返回当前状态。

### 22.7 工具契约与适配器实现规则

每个工具必须有一个编译期契约文件 `src-tauri/contracts/tools/<tool_id>.toml`，格式固定为：

```toml
tool_id = "claude_code"
contract_version = 1
verified_versions = []
verification_date = ""
verification_sources = []
config_format = "json"
requires_restart = "unknown"
capabilities = { direct = "unverified", routing = "unverified", aggregation = "unsupported", mcp = "unverified", prompt = "unverified", skills = "unsupported", sessions = "unverified" }
route_path_strategy = "contract_defined"
route_base_url_template = "http://127.0.0.1:{port}/agent-dock/{tool_id}"
route_suffix_strategy = "tool_declared"
route_suffix_template = ""
route_auth = "header_token"
route_auth_header = "X-Agent-Dock-Token"
route_api_key_path = []
route_token_slot = "route-token"
replay_policy = "never"
idempotency_header = ""
redirect_policy = "reject"

[[paths]]
platform = "windows"
kind = "user"
path_template = "{user_profile}/.tool/config.json"
priority = 1

[[managed_fields]]
mode = "direct"
key_path = ["provider", "base_url"]
value_type = "url"
secret_slot = "api_key"

[[managed_fields]]
mode = "routing"
key_path = ["provider", "base_url"]
value_type = "url"
secret_slot = ""
```

`paths`、`managed_fields`、`capabilities`、`requires_restart`、`verification_sources`、`route_path_strategy`、`route_base_url_template`、`route_suffix_strategy`、`route_suffix_template`、`route_auth`、`replay_policy` 和 `redirect_policy` 缺一不可。`route_path_strategy` 只能是 `contract_defined`、`native_suffix`、`dedicated_port` 或 `unverified`；`route_base_url_template` 只允许使用固定的监听端口和工具 ID，不能接受用户提供的任意路径。`route_suffix_strategy = "tool_declared"` 时，契约必须声明工具原生追加的协议后缀（无后缀时显式为空）；工具客户端会自动追加 `/v1`、`/messages`、`/responses` 等路径时，不能在模板中重复拼接。若工具不能携带唯一工具路径，只能使用契约声明的专用监听端口、工具支持的认证 token/header 做归属校验，或保持只读／不支持。Codex 的 `route_path_strategy` 仍为 `unverified`；I60 已实际观察 0.162.1 在 Provider base_url 后追加 `/responses`，但工具路由接管、认证归属和重试资格尚未核实，不能由直连证据推导路由可用。`route_auth` 只能是 `header_token`、`api_key_token` 或显式启用的 `loopback_untrusted`；`header_token` 必须声明合法 Header 名和 `route_token_slot`，`api_key_token` 必须声明工具原生 API Key 槽位，`loopback_untrusted` 必须把风险写入能力状态。工具投影写入必须保存实际生效的完整 URL 和路径策略。`replay_policy` 取 `never`、`idempotent_only` 或 `idempotency_key`，只有后两者并且满足第 22.11 节条件才允许重试；`idempotency_header` 为空时不得伪造幂等语义。`redirect_policy` 默认 `reject`，允许跟随后必须逐跳重新执行 URL 和凭据边界校验。契约版本升级必须新增夹具，不得原地改变字段含义。`verified_versions` 为空或当前工具版本不在范围内时，`detect` 仍可返回路径和哈希，但 `read` 只能返回只读快照，所有写入命令返回 `unsupported_version`。

适配器必须实现 `detect → read → import → build_patch → validate_projection` 五步；`build_patch` 只能产生受管字段路径和值，不能返回完整文件。补丁应用后必须重新解析并验证：未知字段语义不变、受管字段等于目标值、凭据只写入契约声明的槽位、文件编码和格式满足契约。未支持 JSONC、YAML 标签、特殊 TOML 方言或无法保真的格式直接返回 `unsupported_format`。

### 22.8 跨平台锁与原子文件写入

实例锁固定为 `<config>/locks/agent-dock.instance.lock`；各副本目标锁文件保留 `<config>/locks/<sha256(normalized_target_path)>.lock`。Windows 本地固定磁盘另使用跨会话 `Global\AgentDock.Target.v1.<sha256(normalized_target_path)>` 公共命名内核对象（I34），通过 CreateMutexW 的原子创建/ERROR_ALREADY_EXISTS 区分唯一持有者；不是 Wait/ReleaseMutex 的线程所有权锁，不递归取得，不按 mutex 信号状态抢占。只有新创建者保留不可继承句柄，已存在立即关闭本次句柄并返回 lock_busy；最后句柄关闭时 OS 销毁对象，进程终止不遗留持久占位。对象与私有临时文件共用当前用户/SYSTEM DACL，创建/核验失败即停止，无 Local 命名空间或锁文件回退。UNC、远程映射、可移动/未知卷、非磁盘命名空间及未核实的非 ASCII 目标文件名拒绝；目标替换前后沿用同一路径身份，不用变化的文件 ID 做锁名。Windows 文件句柄仍禁止其他写入/删除共享；Unix 保留 open(O_CREAT|O_RDWR, 0600) 加 OS 非阻塞锁，仅为当前 config 锁域的内部能力，不据此开放跨副本外部写入。锁对象必须在原文件读取和恢复点采集前取得，持有到 pending 阶段和数据库结果登记完成；多文件回滚先按规范化目标路径排序取锁，避免部分恢复后才发现竞争。锁失败返回 lock_busy 或稳定权限/不支持错误，不得通过 PID、进程名或过期时间抢占。

内部同步归档的硬链接恢复保留 I29 边界：只有已登记 RemotePublicationPlan 的固定 outgoing 目标可以使用 Platform 内部的 acquire_for_recovery 取得路径锁，随后仍逐份核验原归档和同操作临时文件、清理已核验临时项，最终目标必须恢复为单链接。普通 acquire_for_path、工具发布与回滚继续拒绝硬链接；该专用入口不经 IPC 暴露，也不允许覆盖或清理未知别名。

规范化路径规则固定为：绝对路径 → 拒绝 `.` 和 `..` 分量 → 解析最近真实现有祖先并拼回缺失目录分量和文件名 → Windows 大小写按不区分处理、Unix 保持大小写 → 现有目标必须读取文件身份 → 符号链接、重解析点、无法解析的共享卷和路径别名默认拒绝写入。I375只读计划/目标锁允许父目录缺失，Windows缺失目录分量限ASCII；全部已有祖先必须核验，权限等非NotFound错误不能视为缺失。实际准备/发布仍要求已准备的真实父目录，只有经业务授权的Skills流程在pending登记后显式创建，不由规范化或底层写入器隐式初始化。不同程序副本指向同一目标时必须取得同一目标锁；不协作的外部程序通过发布前哈希检查处理，冲突即停止。

原子写入器固定流程：同目录 `CREATE_NEW`／排他创建临时文件 → 设定最终权限 → 写入全部字节 → `sync_all` → 读回临时文件并校验 SHA-256 → 再读目标确认 `before_hash` → 原子替换或不覆盖式新建 → 读回目标并校验 `after_hash` → Unix 同步父目录。目标在新建窗口突然出现时返回 `external_modified`，不得覆盖。清理临时文件前必须校验路径属于当前 operation_id、文件类型正确且内容哈希匹配。

底层写入分为计划、准备、发布和显式清理四步，计划只含操作 ID、目标／临时路径及前后哈希，不含正文；同一目录的多目标按文件名摘要分配不同临时路径。准备和发布失败均保留临时文件；不得在 Drop 或通用错误分支删除。错误分别报告 `not_published`、`publication_uncertain`、`published`，仅描述本次调用，不描述该配置操作此前的发布历史：进入替换系统调用后的失败保守视为发布结果不确定，调用成功后的读回／目录刷新失败视为已经发布；均由上层保留 pending 并重新核验，不把错误等同于原文件未变。恢复可从同一计划重新构造写入器，只使用已校验临时文件；禁止覆盖已有临时路径。底层成功只证明文件发布与校验完成，不等于数据库或完整配置操作已提交。

Windows 临时文件创建时使用受保护 DACL，仅当前进程令牌用户和 SYSTEM 可访问，禁止依赖父目录继承后再补权限；新建使用不带 REPLACE_EXISTING 的 MoveFileExW，替换使用 ReplaceFileW（不忽略 ACL 合并失败），保留目标安全描述符。Unix 临时文件从创建起为 0600；新建通过同目录 hard_link 不覆盖地发布，链接成功后文件即已发布，移除临时名或同步目录失败也保留已发布分类；替换使用 rename。实际准备/发布只接受绝对路径、现有真实父目录和普通非链接文件；只读计划及目标锁允许缺失父目录（I375），不会创建目录，拒绝已发现的重解析点、符号链接、硬链接及无权限核验状态。以上是底层文件合同，不解除 D03/D07/D09 的工具写入、完整目标锁和跨平台验证门禁；非协作进程仍存在最后一次哈希核对后的替换竞态。

Windows 长路径原生边界（I37）：CreateFileW、MoveFileExW 和 ReplaceFileW 使用同一 Platform 路径转换：输入必须是普通盘符或扩展盘符的绝对文件路径、已有真实父目录和有效 Unicode 文件名；拒绝 NUL、相对路径、父级分量、UNC 及设备命名空间。父目录经 canonicalize 得到扩展盘符路径，再拼接原文件名，不转换大小写、不依赖全局长路径开关，不把扩展路径写回操作计划或改变确定性临时名/目标锁身份。转换后的路径含终止零最多 32767 个 UTF-16 单元，超过返回失败；组件长度和实际文件系统权限仍由 OS 决定，不宣称所有合法字符串均可创建。已有路径安全检查、私有 DACL、哈希复核和排他创建保留；不能通过转换放行原本被拒绝的链接/别名/共享卷。转换失败在写入系统调用前返回 not_published，系统调用后的不确定/已发布分类保持原合同。恢复接受同一操作旧计划中的普通或扩展盘符路径，重新核验同一确定性临时文件；不重编号、不重建正文、不截断已有暂存文件。验收须覆盖原目标小于 MAX_PATH 而暂名超过的回归、目标与暂名均超过 MAX_PATH、Unicode 父目录、真实新建/替换/私有权限、进程中断后的同计划恢复、外部文件出现时拒绝覆盖及替换共享冲突后的保守状态。该内部修复不构成完整资源导入或外部工具写入验收。

配置字段发布的检查点和重算恢复按 §20.2 I54 执行。Application 持有备份锁及规范化目标锁至数据库终态，每次准备临时文件前登记本次确切哈希和独立加密回滚点；发布后只核对结果与原检查点一致，不再改写预期哈希。待恢复目标不接受新操作；当前模式不能借用其他未核实模式的字段权限。

### 22.9 备份加密格式和恢复

含凭据文件或敏感性未知的文件一律使用加密备份。v1 加密信封固定为：魔数 `ADBK`、版本 `1`、KDF 标识、AEAD 标识 `XChaCha20-Poly1305`、随机 16 字节 salt、随机 24 字节 nonce、Argon2id 参数 `m=65536 KiB,t=3,p=1`、密钥封装信息、密文和 16 字节认证标签；`chacha20poly1305` 必须启用 XChaCha20-Poly1305 能力，不能以 12 字节 nonce 的 ChaCha20-Poly1305 替代。Argon2id 的 salt 不得复用；本机备份使用密钥链中的数据密钥，跨设备导出使用恢复口令派生的封装密钥包裹该数据密钥。AEAD 的 AAD 固定为信封版本、算法、salt、nonce、KDF 参数和密钥封装信息，任何字段变化均导致认证失败。明文载荷使用确定性 CBOR（Map 键按 UTF-8 字节字典序编码，禁止浮点和非标准扩展），包含原始文件字节、规范化路径、源 SHA-256、原文件存在状态和格式版本；绝对路径与明文哈希不得出现在信封外的备份元数据中，索引只保存稳定的 `path_id`。

`key_wrap_mode = keychain` 时，数据密钥随机生成并存入系统密钥链；`key_wrap_mode = recovery_password` 时，数据密钥只由用户明确输入的恢复口令通过 Argon2id 派生封装密钥包裹并随信封保存，不保存口令或本机密钥链引用。未设置恢复口令的备份只能使用本机密钥链模式。密钥链不可用、解密失败、认证标签错误或恢复内容校验失败时返回 `backup_unavailable`，禁止回退明文和覆盖目标。

ADBK/1 精确编码（I16）：固定头为 magic[4]、version:u8=1、kdf:u8（0=密钥链/1=Argon2id）、aead:u8=1、wrap_mode:u8（1=恢复口令/2=密钥链）、memory_kib:u32、iterations:u32、parallelism:u32、salt[16]、payload_nonce[24]、wrap_info_length:u16、ciphertext_length:u32；整数统一大端序。头长 66 字节，随后为 wrap_info 和含 16 字节标签的 ciphertext，不允许尾随字节。恢复口令的 KDF 参数固定 65536/3/1，wrap_info 为独立随机 wrapping_nonce[24] 加被封装的 32 字节数据密钥及 16 字节标签，共 72 字节；封装密钥的 AAD 为固定头加 wrapping_nonce。密钥链模式 KDF 参数为 0/0/0，wrap_info 为 UTF-8 account（backup/<backup UUID v4>/<generation UUID v4>），service 固定 agent-dock；只使用数据库/pending 提供且与信封一致的引用，禁止根据未可信信封任意查询密钥链。载荷 AEAD 的 AAD 为完整固定头加 wrap_info。两种模式的 salt/nonce 均由 OS 随机源生成，随机源失败返回错误；密钥、解密正文及中间明文缓冲按生命周期清零。

载荷字段按 UTF-8 字典序固定为 bytes（CBOR byte string）、existed（bool）、format_version（1）、normalized_path（绝对路径字符串）、source_hash（小写 SHA-256）。恢复时拒绝非规范编码、重复/未知字段、尾随内容、错误版本、哈希不符以及 existed=false 但 bytes 非空；载荷最大原文 64 MiB、路径最多 32768 字节，信封额外开销最多 64 KiB，封装信息最多 1024 字节。跨设备解密保留源设备绝对路径作为受保护元数据，不能据此自动写入目标设备；实际恢复必须通过适配器白名单重新绑定并执行配置发布事务。备份索引 content_hash 只记录整个密文信封哈希，不能记录源明文哈希或绝对路径。此前只供测试的短头原型没有生产写入/索引入口，不识别为本合同的正式恢复点。

自动备份触发固定为：首次改写某个受管文件、进入 Routing 接管、数据库迁移、用户执行备份和云同步导出；普通读取、无变化投影和同哈希重复写入不创建新备份。桌面进程启动后每 60 秒轮询策略：`on_change` 比较最近持久化操作时间与最近已验证数据库备份时间，`daily` 按 UTC 24 小时窗口判断，`manual` 不自动创建；轮询不会把自身同一时间戳的备份重复触发。数据库备份清理在自动备份成功后执行独立补偿动作，默认保留最近 20 个、最多 30 天且总大小不超过 2 GiB；仅删除已验证、路径归属于 `config/backups/database/<backup_id>.db`、普通文件且内容哈希匹配的数据库恢复点，被 pending／快照引用、路径不归属、文件类型异常、哈希不符或删除失败时保留并计入失败。清理失败不能把已成功创建的备份报告为失败。设置页占用扫描固定 `config/backups` 目录的普通文件并包含未登记残留；不跟随符号链接或 Windows 重解析点，目录读取失败、特殊文件、条目超限和大小溢出计为扫描问题，不把索引元数据当作完整磁盘占用。工具恢复点清理、数据库备份容量预检、跨设备恢复及密钥轮换按本节规则执行；数据库备份创建前若固定备份目录扫描存在问题或总占用达到 2 GiB，返回 `backup_unavailable` 并不创建新的发布操作；自动策略先尝试清理后复用同一预检。本机 keychain 封装的备份不进入 ADSN/1；跨设备或 portable 导出只能选择 `recovery_password`，导入时不得假设目标设备存在原密钥链引用。密钥轮换生成新数据密钥并重新封装保留备份，全部引用完成后才删除旧密钥；恢复口令不写入数据库，强度不足（少于 12 个 Unicode 字符）拒绝创建便携备份。

备份写入顺序固定为：pending 登记预期路径 → 同目录临时文件写入并刷新 → 原子改名 → 读回校验 → 写入 `backup_records` → 提交索引事务。崩溃发生在索引前时，启动只把文件标记为未登记候选，不得当作有效备份；清理必须先删除正文、确认成功后再删除索引，正在被 pending 或保留策略引用的备份不得删除。

工具恢复点内部管线（I16）：仅处理已有 config pending 的现有原文件，`pending_operation_files.before_hash=NULL` 不创建备份。`backup_plan_json` 先登记 backup ID、类型、operation/tool/path ID 和新密钥引用；目录固定为 config/backups/encrypted/<backup ID>.adbk。密钥引用为每个恢复点独立的 backup/<backup ID>/<generation UUID>，新建后必须回读一致，失败保留计划，不删除仍被引用的密钥。加密后先在计划中持久化密文哈希和大小，再按 §22.8 准备/发布，不在事务内等待密钥链或文件 I/O。读回信封后必须解密，并与 pending 的规范化源路径、before_hash 和存在状态核对，才允许同一短事务写入索引、设置操作级 rollback_backup_id。恢复优先校验已登记密文哈希的最终文件或临时文件，不能因索引缺失重建新密钥或覆盖已有文件；完整有效且未登记的文件在校验后可补登记，残缺/冲突/密钥不可用则保留现场并将原操作标为 recovery_required。此服务的成功只确认恢复点可用，不完成配置操作，不绕过目标锁或生产适配器门禁。

工具恢复点保留边界（I55）：tool_first_write、tool_takeover 始终 protected，不参与常规数量、年龄或容量清理；候选视图和最终索引删除均检查类型保护。仅无活动引用的 operation_rollback 可按既有策略清理；I54 已被新基线替代的旧回滚点可以清理，活动回滚点及原始首次恢复点继续保留。原始恢复点释放需后续独立生命周期授权。

### 22.10 启动、退出和崩溃恢复

启动固定顺序为：路径和权限检查 → 实例锁 → SQLite 打开与迁移 → 密钥链可用性探测 → 备份索引校验 → credential pending 协调 → config pending 恢复 → 工具快照只读扫描 → 路由监听状态查询 → UI。任何 pending 恢复无法证明文件、备份、权限和源版本时保持文件原样并进入 `recovery_required`。

正常退出固定顺序为：拒绝新写入 → 等待现有操作到达 `committed` 或明确恢复边界 → 保存 `routing.restore_modes` → 恢复工具直连并读回 → 排空日志队列 → 停止 Axum → 释放锁。恢复失败时取消关闭并保持路由运行；30 秒后只显示强制退出按钮，不能自动强退。强制退出必须保留 pending、显示工具仍可能指向本机路由，并在下次启动先恢复 pending。

### 22.11 本地路由、协议和重试默认值

路由统一模型的缺省类型固定如下，协议适配器不得自行增加隐含字段：

```rust
pub enum MessageRole { System, User, Assistant, Tool }
pub enum ContentBlock {
    Text { text: String },
    Image { media_type: String, data_base64: String },
    Thinking { text: String },
    ToolCall { call_id: String, name: String, arguments_json: String },
    ToolResult { call_id: String, content: Vec<ContentBlock>, is_error: bool },
}
pub struct UnifiedMessage { pub role: MessageRole, pub content: Vec<ContentBlock> }
pub struct UnifiedTool { pub name: String, pub description: Option<String>, pub input_schema: serde_json::Value }
pub struct ThinkingConfig { pub enabled: bool, pub budget_tokens: Option<u32> }
pub struct RequestMetadata { pub operation_id: Option<OperationId>, pub client_request_id: Option<RequestId> }
pub struct UsageSnapshot { pub input_tokens: Option<u64>, pub output_tokens: Option<u64>, pub cache_read_tokens: Option<u64>, pub cache_write_tokens: Option<u64> }
pub struct UnifiedResponse { pub model: String, pub content: Vec<ContentBlock>, pub stop_reason: Option<String>, pub usage: UsageSnapshot }
pub struct ProtocolStreamState { pub request_id: RequestId, pub emitted_headers: bool, pub ended: bool, pub item_map: std::collections::BTreeMap<String, StreamItemRef> }
```

消息内容顺序、工具调用与结果的 `call_id`、图片媒体类型和 base64 数据必须保留。单个内容块超过 10 MiB、无效 base64、重复 `call_id` 或流结束后继续产生事件均返回 `parse_failed`；不支持的 Thinking、图片或工具调用返回 `unsupported_format`，不得静默丢弃。

共享监听固定为回环地址 `127.0.0.1`，默认端口为 `15721`，实际端口从 `settings.routing.listen_port` 读取。`/agent-dock/<tool_id>/<protocol>` 只能作为默认逻辑归属示例；最终 URL 必须由工具契约的 `route_path_strategy`、`route_base_url_template` 和 `route_suffix_strategy` 生成。工具原生客户端会自动追加 `/v1`、`/messages`、`/responses` 等路径时，`base_url` 只能写到追加前的位置，不能重复拼接；具体追加行为没有夹具证据时标记 `unverified`。无法携带唯一工具路径的工具只能使用专用监听端口、契约支持的认证 token/header，或保持只读／不支持。路由认证按工具契约选择 `header_token`、`api_key_token` 或 `loopback_untrusted`：前两者使用密钥链中的 per-tool route token，第三种仅在用户明确启用时允许，并在 UI 标记为“本机进程可伪造请求”，不得显示为无认证风险。浏览器来源默认拒绝，不能仅凭 loopback 地址作为身份认证。

请求体累计上限 10 MiB，超限返回 `413 body_too_large`。默认超时为首字节 60 秒、空闲 120 秒、逻辑请求 600 秒；首字节定义为收到上游响应头，空闲以任意有效协议事件重置。每个逻辑请求最多 3 次尝试，退避为 100 ms、500 ms、2000 ms，指数退避加 20% 随机抖动，`Retry-After` 取值上限 30 秒。一次尝试从向上游发送请求开始计时；逻辑请求超时包含所有退避和尝试时间。

重试先按发送阶段判定：连接建立前失败属于 `not_dispatched`，可按候选队列重试；请求已发送但尚未收到响应头属于 `result_unknown`，非幂等请求禁止重试；收到 429、500、502、503、504 后，只有工具契约明确声明请求可重放时才允许重试。认证、参数、模型不存在、权限错误、客户端取消、已发送响应头后失败和结果未知的非幂等 POST 禁止重试。结果未知统一返回 `upstream_result_unknown`，不得伪装为未执行。所有尝试分别写入 `request_logs`，最终尝试由事务标记。

可重放必须同时满足：契约 `replay_policy` 不是 `never`；请求体可重新编码且没有一次性流／文件；工具支持契约声明的幂等 Header 时，Header 使用同一逻辑 `RequestId` 且不泄露给不支持该协议的上游；上游请求尚未向客户端发送响应头。未满足任一条件即按结果未知结束。重定向默认拒绝；若契约允许，跟随每一跳都重新校验目标 URL、私网策略和凭据，跨主机时丢弃原认证 Header，并将重定向次数限制为 3。

### 22.12 同步、CLI 和会话功能的固定默认值

本地 outgoing 归档按 §20.2 I45/I53 默认保留，仅经原来源版本/哈希授权和二次确认执行单文件清理；独立 /sync/archives 合并列出已登记发布与尚未登记远端发布的双向父归档，提供持久状态、分页、安全取消与原操作恢复。已登记发布使用原 journal，未登记来源使用明确的 syncOperationId 和 null publicationStage，不创建虚假发布记录。原发布 removed 或原父 archiveRemoved 状态和清理成功在同一事务提交；远端残留 cleanup_status、临时/未知文件和其他恢复依据不因此获得删除授权。

确认上传产品入口（I44）：本机/远端审查、同一操作原子晋升、完整检查、固定私有归档及 I28 条件发布按 §20.2 I44 执行。只有上传 Completed 收据代表归档与索引已核验；恢复显式使用原 ID、原计划和原归档，独立 /sync/upload 提供进度、安全取消和待恢复确认。准备中断标失败，形成计划后沿用 I28/I29；不重新采集替代原授权，也不以结果不明冒充成功。S3/双向自动策略及残留清理仍待完成。

只读 WebDAV 产品入口（I43）：webdav_snapshot_review(request) 返回十分钟目标/revision/强 ETag/完整索引审查；webdav_snapshot_download(source, reviewOperationId, expectedHeadSha256) 只在最终收据事务成功后返回二进制 ADSN/1。下载前后条件读索引并比较内容，任何归档/清单/引用/凭据/取消失败均不返回正文；同操作 ID 不再次读取。游标限 32 KiB，仅含参数与审查/验证收据，不保存 ZIP 或凭据；启动中断标失败后用新 ID 重新审查。独立 /sync/import 来源入口复用 I42 全部选择与授权，下载收据不等于本机导入成功。详见 §20.2 I43 和[验证证据](验证/2026-10-18-WebDAV完整快照拉取.txt)。

完整快照内容合同（I30）：保留已有四类 `ConfigSnapshot(version=1)` 本地交换格式；完整云数据使用独立的 `PortableSnapshot(version=1, profile=portable)` 白名单 DTO，仍封装在 ADSN/1 中，不新增主存储。保留资源 UUID、revision、模型能力及四项定点价格、工具绑定、资源绑定、仓库、项目及路由策略；项目的历史引用允许版本落后，但资源本体缺失或旧版无类型引用必须停止采集，不能静默丢弃。设备路径、密钥链引用和运行状态不进入 DTO；未知 provider/model metadata 及非空工具 config patch 暂不具备可移植字段合同，存在时返回稳定不支持，不以空值代替原配置。模型映射仅接受模型 ID 到已有模型 ID 的映射。

Skills 实体只从固定 `config/skills/<UUID>` 读取，文件清单使用跨平台相对路径、大小、SHA-256 与执行位；执行位进入 database.json，manifest 每个文件仍保持既定字段集，使用 `kind=skill_file,id=<skill UUID>`。内容清单哈希沿用现有扫描的 `<UUID>/<path>\0<size>\0<sha256>\n` 规则；文件执行能力由单独受哈希保护的布尔值表达，Windows 采集为 false，不声称能恢复 Windows 不具备的来源执行位。文件和 SQLite 不能形成操作系统级联合快照：所有数据库查询处于同一只读事务，随后核对本体哈希，再复读数据库和文件清单；变化即返回 external_modified，不自动拼接不同代内容。非协作外部写入仍有最后核对后的竞态，归档只使用已核验内存字节，不再读取源路径。

本合同先实现内部采集与归档校验，不据此开放 sync_execute；Prompt、MCP 参数和 Skill 自由内容可能含用户自行嵌入的敏感信息，完整秘密审查、导入预览、设备/凭据重关联、资源发布恢复及生产编排完成前继续保留云写入门禁。不得把白名单字段排除等同于可检测任意秘密。

portable v1 实施限额：database.json 8 MiB、manifest.json 4 MiB、归档 64 MiB、资源正文合计 64 MiB、单文件 8 MiB、资源文件最多 9,997 个（加三个固定条目不超过 10,000）。只接受 Stored/Deflated 的完整单卷标准 ZIP；拒绝 ZIP64、重复条目、大小写/目录冲突、链接、特殊文件、未知条目、加密条目和未匹配的资源。manifest 的规范编码固定为 DTO 声明字段顺序及紧凑 UTF-8 JSON，objects 的顺序参与哈希；模型映射的键按序编码，重复键拒绝。资源清单与 manifest 每项归属、revision、大小、哈希以及 ZIP 执行位必须一致。当前只编码/读取无删除标记的完整内容，删除传播仍待逐项确认与可恢复导入实现；不将缺失对象解释为删除。

完整快照只读预览合同（I31）：以 Provider（含模型）、工具绑定、工具 Provider 绑定、MCP（含绑定）、Prompt（含绑定）、Skill 仓库、Skill（含清单及绑定）、项目（含项目快照）、模型价格和工具路由策略（含成员/别名）为可审查对象。先验证整个归档与所有引用，再读取并核验本机完整快照。比较前按类型化身份排序无序集合；排序值、版本、价格、正文、执行位及引用仍参与 SHA-256。同类型同稳定 ID 同哈希为 identical；同 ID 不同哈希为 conflict；仅名称/目录/仓库来源相同而 ID 不同为 identity_collision，不自动合并、借用凭据或改写引用；本机缺失且无身份碰撞为 added。嵌套模型 ID 被其他本机对象占用也必须显式冲突。本机缺少资源实体、存在未知可移植字段或未完成 Skill 操作时停止预览，不能以数据库旧哈希冒充已核验本机文件。

预览只列出凭据与目录/工具关联要求，不采集密钥值、不检查上游账号：Provider/MCP 非匿名认证在缺少本机对象、连接身份不同、槽位未配置或存在 pending 时要求重新关联；兼容的已有引用只标记 reference_unverified，不能视为密钥链可读或自动复用授权。项目相对目录标识仍须明确确认本机目录关联；原生投影仍待已核实工具路径。当前无确认导入入口，不产生配置或资源写入。

只读预览通过主窗口 Raw IPC 接受至多 64 MiB ZIP，Header 只包含 UUID v4 操作 ID、SHA-256 和明确 preview 确认，不接受设备文件路径。operations 只持久化动作、摘要、阶段和计数，不保存归档、资源正文、对象名称或凭据引用。后台任务使用通用状态/取消；重启将未完成预览标记 interrupted，必须重新选择文件。预览详情仅缓存于内存，最多 4 组、同时至多 2 个运行任务、详情序列化总预算 16 MiB、完成后 5 分钟到期；正文验证后释放，不缓存原始归档或资源。列表按类型/状态筛选，每页 1～200 项，游标绑定筛选和预览摘要；过期/清除后要求重新选择，不把操作完成收据当作可恢复配置。后续真正导入必须重新提交归档并复核归档、清单、完整本机基线及选择摘要，不能直接执行缓存预览。

云同步使用版本化快照 `ADSN/1`：ZIP 容器内固定包含 `manifest.json`、`database.json`、`resources/`。`database.json` 是独立快照 DTO，不是 SQLite 文件或表的直接序列化，只允许以下集合及字段：`providers`（非敏感基础字段、`revision`、模型 ID／能力和价格快照）、`tool_bindings`／`tool_provider_bindings`（模式、资源 ID、顺序、非敏感 patch、`revision`）、`mcp_servers`／`mcp_bindings`（非敏感配置和绑定）、`prompts`／`prompt_bindings`（内容、类型、绑定和内容哈希）、`skills`／`skill_repos`／`skill_bindings`（来源、版本、清单哈希和相对资源路径）、`projects`／`project_snapshots`（快照 DTO 和相对目录标识）、用户价格和路由策略。明确排除 `provider_credentials`、`mcp_credentials`、`route_credentials`、`keychain_service/account`、`operations`、`pending_operations`、`backup_records`、`request_logs`、健康状态、活动监听状态、绝对设备路径、`projects.directory`、`skills.install_path`、`prompts.source_path`、`sessions.source_path` 和 WAL；这些字段在导入端以待重关联或本机状态处理。资源文件只允许位于 ZIP 内的相对路径，解压前拒绝 `..`、绝对路径、符号链接和超过总大小上限的条目。

`manifest.json` 固定字段为 `format`、`snapshot_id`、`created_at`、`app_version`、`contains_device_paths`、`objects`、`manifest_sha256`；`manifest_sha256` 计算时将该字段置空并对规范化 JSON 编码求 SHA-256，避免自引用；每个 `objects` 元素包含 `kind`、`id`、`relative_path`、`size`、`sha256`、`deleted` 和 `revision`。`contains_device_paths` 在 v1 必须为 `false`；若未来引入可迁移路径，只能使用逻辑 `path_id` 并在导入预览中逐项重关联。导入先校验全部哈希、DTO 版本、引用完整性和资源大小，再展示差异，默认 `preview_only`；同 ID 同哈希跳过，冲突对象逐项要求用户选择 `keep_local` 或 `replace_local`，不自动合并或删除。删除传播只有 manifest 明确标记且用户逐项确认时才执行。

WebDAV 使用 `PROPFIND`、`GET`、`PUT`、`DELETE`，S3 使用官方 AWS SDK 的 `HEAD`、`GET`、`PUT`、`DELETE`；远端 ETag 与 manifest SHA-256 同时校验，不能把单部分上传的 ETag 当作内容哈希。每次同步都创建 `operations(operation_kind = 'sync')`，将远端 ETag、manifest 哈希、分片游标和冲突记录写入 `cursor_json`；网络中断保留本地 pending 和分片临时文件，恢复时从 ETag 重新确认，不能继续使用过期远端内容。同步凭据通过密钥链引用保存，网络错误统一映射为 `upstream_unavailable` 或 `permission_denied`。S3 区域、端点和桶路径必须通过 URL／SSRF 校验；不支持自定义签名实现时不得用普通 `reqwest` 请求冒充 AWS 认证。

CLI 执行只允许固定可执行文件名和显式参数数组，禁止 shell 拼接；单次进程超时 30 秒，stdout/stderr 各最多 1 MiB，退出码、版本解析和权限错误分别记录。升级先读取版本和安装路径，下载文件写入临时目录并校验 SHA-256，替换失败保留旧文件；未确认来源或重复安装只报告，不自动删除。

WSL 首阶段只读发现固定执行 `wsl.exe --list --quiet`，限制 5 秒超时和 1 MiB 输出，兼容 UTF-8/UTF-16LE 并按不区分大小写去重发行版名称。发现结果不返回 Linux 绝对路径，也不启动发行版或读取其文件；Linux 工具路径、配置路径、Windows/WSL 读写归属、路径转换和权限规则在 D13 核实前保持 `unverified`，设置页必须明确显示该状态，不能把发行版可见性当作配置能力。
用户可以在已发现发行版中输入绝对 Linux 路径执行只读 `wsl.exe -d <发行版> -- wslpath -w <路径>` 预览转换；发行版必须来自本次发现结果，路径拒绝相对路径、`..`、控制字符和超长输入。转换结果只用于界面核对，不代表目标工具配置路径已确认，也不开放 WSL 文件读写或工具执行。

会话扫描器使用文件大小、修改时间和尾指纹增量读取；单文件上限 100 MiB，单批最多 1000 条消息。解析失败保留原始文件和错误偏移，已解析消息不得伪造为完整会话。来源未列入契约时只保存文件索引和哈希，不进入已支持会话统计。

完整快照导出内容检查合同（I32）：完整 profile 导出必须重新采集真实数据库与资源，并在编码前对所有 JSON 字符串（含键）及资源原始字节检查认证材料。结构化凭据引用始终排除；另读取当前 Provider、MCP、路由和同步目标的受管密钥，仅用于内存匹配，不经 IPC、日志或文件返回。存在凭据 pending、密钥链不可用/引用缺失、检查预算超限、检查期间凭据清单或内容变化时停止，不能忽略该槽位继续导出。复用锁定版本 aho-corasick 1.1.5 的非连续 NFA 和 regex 1.13.1 执行有界多模式及语法匹配，避免逐密钥遍历全部资源的乘法开销。最多 4096 个受管引用、每个密钥 64 KiB、编码匹配模式累计 4 MiB；匹配器报告的自身内存超过 64 MiB 时拒绝，不把它等同于进程峰值内存上限。源密钥和派生编码缓冲使用 Zeroizing，第三方匹配器仅在当前任务内持有、不缓存或序列化。

内容检查拒绝受管凭据原始值、标准/URL-safe Base64（有/无填充）、serde JSON 规范转义、UTF-16 LE/BE 及 URL 百分号规范大小写编码，以及明确的认证 Header、凭据赋值、私钥、已知 Token 格式和 MCP 相邻认证参数；保守的语法规则可能拒绝包含具体非空示例的说明文档，需要用户清理或改写，不提供强行绕过。错误不回显命中内容或文件名，不静默删除或替换正文。检查不等于任意秘密识别：拆分、加密、混合/任意自定义编码和未登记的无格式秘密不能由此证明不存在。自由内容确认是用户检查正文的声明，不是自动扫描的无秘密证明。

本地完整导出分为独立操作的清单生成和二进制下载。主窗口 `portable_snapshot_export_review` 重新采集并检查，只返回/持久化 operation ID、内容摘要、对象/文件/字节计数及 10 分钟到期时间；正文与密钥值哈希不写入收据。用户确认自由内容后调用 `portable_snapshot_export_download`，包含新 UUID v4、已完成清单 ID、审查内容 SHA-256、confirm 与 confirm_no_embedded_credentials；后端重采集、重查凭据和到期时间，摘要不一致即停止。使用既有 ADSN/1 完整编码器，通过 Tauri Raw Response 返回 ZIP，不在 config 中创建明文导出文件。前端只在当前操作仍有效且未取消时交给浏览器下载，说明“已发起下载”而非证明文件已保存。

每次任务最多运行一个，以通用 operations 记录进度和取消，应用内凭据写锁保持到终态提交；不强行打断密钥链调用或 SQLite 提交。终态提交失败不返回归档，启动将中断任务标记 runtime_unconfirmed/取消，不能凭完成收据恢复字节。操作 ID 不重用；IPC 响应丢失后可用新 ID 在有效清单下重试，重采集内容变化则重新审查。取消后迟到字节清零并丢弃，不启动下载。清单不缓存正文，关闭页面不影响数据库收据；此流程不解除生产云同步、资源导入或跨设备恢复门禁，也不宣称旧四类子集/其他资源导出已经具备同一内容检查。

配置导出统一检查合同（I33）：旧四类 ConfigSnapshot 子集与 Provider、MCP、Prompt、项目单类 JSON 出口，均在 Application Service 中复用 I32 检查会话；采集前取得应用内 credential_write_lock，检查不可变结果中所有 JSON 键/字符串，返回前复核凭据引用、代次及密钥值。原始导出格式/文件名保持兼容，五个 IPC 入口均限定主窗口。没有受管凭据的空库仍执行语法检查；任一受管槽位不可核实、存在 pending、命中模式或凭据变化都拒绝，不返回部分正文，不提供确认强制放行。内部编码器只接受已采集值，不作为公开 IPC 导出入口。单类导出及子集不新增持久操作，也不宣称具备完整 profile 的清单/到期/下载协议。检查范围与局限沿用 I32；会话 Markdown、复制和原生文件投影不在本增量内，不因此解除云同步门禁。

完整快照选择与导入准备合同（I35）：输入为当前有效的只读预览 ID、归档/预览/完整本机快照摘要、全部非 identical 对象的显式选择，以及重新提交的原始归档。选择包含 kind、稳定 identity、incoming_hash、existing_hash 和 keep_local/use_incoming；新增对象的 keep_local 表示跳过，identical 自动保留且不接受额外选择。未知、重复、缺失选择返回 invalid_input，对象哈希或基线变化返回 external_modified。选择按类型/身份排序求摘要，不依赖前端分页或提交顺序。

先以同类型稳定身份合并全部十类对象，保留未出现在归档中的本机实体，不传播隐式删除、不按名称借用身份。身份碰撞可在所有相关对象显式选择后的最终集合中消解（如两个已有对象互换名称）；最终仍有重复身份/名称、缺失模型/仓库/项目资源绑定或同工具多个 Skill 占同一目标目录则整体 conflict。目录按相对路径 Unicode 小写保守比较；不声称覆盖 Unicode 等价及目标文件系统全部规则。准备结果仍为可移植源版本；I36 已实现内部事务的本机单调 revision 映射和项目历史版本处理，尚未接入产品提交编排。

Application 准备层复用真实完整 ZIP 解码、双重数据库/资源采集、预览关联说明及内容检查；取得凭据写锁，重新计算完整预览摘要，拒绝过期/清除、凭据 pending、缺失密钥链槽位及已覆盖秘密格式。完整来件即使选择跳过也检查；按最终 Skill 选择本机或来件清单的字节，逐文件核验大小/哈希后移交内存，不混用另一来源。再次采集本机与凭据清单、核对内容及有效预览后返回计划。返回只包含内存内容、选择/计划摘要和所选对象关联要求，不写正文暂存、工具配置、密钥链或数据库业务行，不产生已提交收据。没有 IPC、自动复用凭据授权或原生同步；后续提交必须另行实现可恢复资源发布、全部基线的提交前复核、同一 SQLite 事务及明确凭据/项目目录关联，不得直接把此计划当作可跨重启执行状态。

I36 内部元数据提交合同：仅供 Application 持有发布/凭据锁并完成真实资源核验后在同一 SQLite 写事务调用，不注册命令。输入是预览时本机完整快照、重新核验的来件、I35 全量选择、允许保留兼容本机凭据的 owner 集合和受管凭据清单摘要；事务内复核忽略 Skill 文件清单、其余字段及版本都参与的规范化元数据哈希，并复用完整凭据清单核对 service、account 和代次，不只依赖业务 revision。存在工具配置/凭据/Skills/项目发布 pending 时停止。重新构建选择计划，映射版本，写入十类元数据及嵌套模型/绑定/价格/路由成员/别名，返回目标元数据摘要与对象数，不单独写“已导入”收据。内部保存点保证失败时即使调用方捕获错误继续外层事务，也不保留部分配置；外层 commit 失败仍须整体回滚。

I36 版本与约束：新增行使用来源版本，已有被选入且完整内容/版本变化的行取 max(来源,本机)+1，i64 上限溢出停止；未改变的嵌套行和未选对象保留本机版本。导入项目的引用仅在等于来源当前版本、且对应内容被选入或与本机相同时映射至新版本；历史引用保持旧值，若其数值恰与另一来源的本机当前版本相同而无法证明内容一致，则 conflict 并要求重新采集，不能以魔法零值代替未知。项目快照版本在引用映射后比较正文并计算，最终计划摘要也重新计算；未选入的本机项目不改写引用，以原有版本比较表达过期。模型名称/仓库来源/项目目录交换采用事务内不冲突暂名和延迟外键校验，最终 foreign_key_check 及规范化元数据读回一致后恢复原约束模式，避免删除模型导致未选择路由别名级联消失。Skill 绑定先删除所有选入实体的旧绑定再写新集合，以支持目录交换，未选实体不删除。

I36 本机状态：新 Provider 的路由资格为 unknown、核验为 unverified；已有 Provider 连接身份变化使核验失效。API Key、OAuth、路由凭据、同步凭据、绝对设备路径和健康日志均不从来件恢复。已有 Provider/MCP 凭据只允许在连接及槽位完全兼容且 owner 被明确授权时保留，否则 credential_conflict；不自动删密钥链/引用，不改变凭据表。所选 Skill 绑定标记 pending 并清除上次同步依据；新旧资源绑定涉及工具的既有投影快照清除期望投影依据并增加版本，原有 external_drift/conflict/recovery_required 状态保留，其他状态标记 pending，已观察文件哈希及最后写入时间不改。此层不写原生文件、不启动路由、不证明文件已经发布，也不提供跨重启恢复；产品执行入口必须在后续发布/恢复编排中满足全部前置条件，资源发布沿用 I37 已核实的 Windows 长路径原生接口边界。

I38 资源恢复点前置合同：输入为 UUID v4 操作 ID、重新核验的完整本机快照及 I35 选择计划；仅为选入 Skill 中将被改写或移除的旧文件生成恢复点，路径、哈希、大小及执行位完全未变的文件跳过，新 Skill 没有原文件不伪造备份。不可变请求摘要绑定完整源快照、元数据、最终选择计划和按身份排序的完整源/待备份文件清单；另一身份摘要绑定恢复点 UUID 和密钥代次，不随封存/进度变化。重复操作只复用持久化身份，新增/变更请求不能抢占已有 ID。计划 JSON 限 16 MiB，源和待备份清单复用 portable 文件数、单文件及总量预算。每份恢复点完成前均核验真实文件哈希及目录归属，原子发布后的数据库登记失败保留可恢复文件；已封存后不重新生成密文或换钥。全部恢复点就绪仅进入 running/waiting_user/pending，不表示资源已发布；当前阶段无原生文件修改、密钥复用授权或业务元数据提交。最终事务仍检查取消标记，取消不返回准备成功；取消/失败及恢复不会删除既有恢复依据，通用备份清理继续保护相关记录和密钥。后续完整导入必须重新校验全部前提，不能把 waiting_user 当作提交许可。

I38 实施记录（2026-10-18）：`domain/portable_resource_backup.rs`、`application/portable_resource_backup_service.rs`、`repository/portable_resource_backup_repository.rs` 和 `platform/portable_resource_backup.rs` 已实现上述内部前置合同，启动分类及通用清理保护接入既有 Repository。13 项定向测试通过；完整 503 项回归中 499 通过、4 忽略、0 失败。使用真实临时 SQLite/私有文件/ADBK/1，密钥链为内存夹具，中断为故障钩子和数据库重开，未冒充真实进程崩溃、系统密钥链或跨平台验证。资源可恢复发布/回滚、与 I36 联合提交、凭据/目录授权及 IPC/UI 尚未完成，不提升 P8/T3/T4/T19 整项状态；见[完整导入资源加密恢复点](验证/2026-10-18-完整导入资源加密恢复点.txt)。

I39 目标资源暂存前置合同：固定目录、文件身份、预算、内容检查、恢复和取消边界见 §20.2 的 I39；运行配置及目录例外见 §4。阶段成功只证明所选目标字节在本次核验时可供后续发布，不证明 I38 原文件恢复点已准备，也不授予凭据或目录权限。历史 ready 文件若已丢失，重交相同字节也停止，不将其当作从未写入文件重建。后续真实发布必须重新取得所有目标锁、核验全部暂存及原文件恢复点，并与 I36 元数据事务组成可恢复编排；不得直接把 `.resource` 文件移动到工具路径或当作已导入结果。

I39 实施记录（2026-10-18）：`domain/portable_resource_stage.rs`、`application/portable_resource_stage_service.rs`、`repository/portable_resource_stage_repository.rs`、`platform/portable_resource_stage.rs` 及启动分类已实现上述内部合同。19 项定向测试通过；完整 522 项中 518 通过、4 忽略、0 失败；正常 cargo check 通过，128 条 dead-code 警告保留。Windows 真实文件/SQLite 及内存密钥链、故障钩子验证不替代真实系统密钥链、Tauri、跨平台或完整导入验收；见[完整导入资源持久暂存](验证/2026-10-18-完整导入资源持久暂存.txt)。

I40 受管资源发布合同：Application 持有 Skills 恢复锁、凭据写锁和备份写锁，先取得全部 Skill 根及逐文件锁，再核验真实来源目录、持久化 I38/I39 子计划及恢复点索引，登记父操作完整计划后才改文件。中间态用不可变 before/after 清单、完整目录清单及两个文件操作 UUID 识别；不相信历史进度，不从残缺暂存猜测正文。每文件步骤之间复核取消、完整元数据与凭据库存；就绪前重新核实未选资源、密钥及全部目标。保留原空目录，支持受管文件/目录转换，仅删除已核验且为空的目录。详情、Windows 别名拒绝及内部暂名长度规则见 §20.2 的 I40。

资源发布成功仅标记 running/files_published/pending，保留旧元数据并预约阻止新的 Skill 安装、更新、扫描、绑定及恢复变更；不开放执行 IPC。取消先持久化回滚方向，回滚不接受再次取消，恢复先检查全部 ADBK 独立密钥和真实目标，再从加密原文恢复。回滚不依赖当前 Provider 密钥、未选元数据或目标暂存仍可用；显式回滚终态 rolled_back，取消回滚终态 cancelled。回滚中断后启动保留方向，只能继续回滚；冲突/缺失密钥停止并保留全部依据。I36 联合提交、显式凭据/目录授权、完整导入收据、释放/清理及 IPC/UI 继续由后续编排完成。

I40 实施记录（2026-10-18）：上述 Domain/Repository/Platform/Application 资源阶段及启动恢复、Skill 变更预约已实现。20 项定向通过；完整 542 项中 538 通过、4 忽略、0 失败；cargo check 通过，159 条 dead-code 警告保留；格式和差异检查通过。仅 Windows 真实文件/SQLite/内存密钥链及故障注入验证，未完成 I36 联合提交、授权、完整导入 IPC/UI 或生产云同步，不提升整项验收；见[完整导入资源发布与回滚](验证/2026-10-18-完整导入资源发布与回滚.txt)。

I41 联合提交实施记录（2026-10-18）：按 §20.2 的 I41 在首次资源修改前冻结提交意图，显式验证兼容凭据保留授权及所选项目相对逻辑目录；这不授权物理/原生目录写入。`domain/portable_commit.rs`、既有资源发布 Application/Repository 及内部 import 入口已实现文件锁覆盖至 I36 元数据/收据同一 COMMIT，失败保留及无请求正文恢复、历史收据幂等和取消/回滚边界。旧 I40 无意图操作保持仅 files_published，不得晚附授权升级。16 项定向通过，全量 558 项中 554 通过、4 忽略、0 失败；cargo check 通过（165 条 dead-code 警告保留），格式及差异检查通过。只有 Windows 隔离验证，不代表真实系统密钥链、Tauri、账号或跨平台；产品有效预览/显式确认到准备/执行的串联、物理目录/凭据新关联、清理和生产云同步仍待完成，当前不注册执行 IPC。见[完整导入资源元数据联合提交](验证/2026-10-18-完整导入资源元数据联合提交.txt)。

I42 产品编排实施记录（2026-10-18）：新增 `domain/portable_execution.rs`、`application/portable_execution_service.rs`、`repository/portable_execution_repository.rs`、`commands/portable_import.rs`，将有效预览/逐项选择、审查与凭据保留/逻辑目录确认、I38/I39 准备和 I41 联合执行接入六个主窗口命令及独立 `/sync/import`。父操作冻结原确认及子 ID；准备恢复要求同哈希归档，发布后恢复无需归档，父状态故障从真实子收据修复，历史重放保留后续修改。13 项新增定向通过；全量 571 项中 567 通过、4 忽略、0 失败，cargo check 和前端构建通过。真实 Windows SQLite/文件与内存密钥链、浏览器组件替身有证据，真实 Tauri/密钥链、跨平台、物理目录和新凭据关联、清理及生产云同步仍未完成或验证。I35～I41 的“仅内部/未开放 IPC”是对应增量当时的限制；当前只在 I42 明确的受管配置范围内开放导入，仍不允许绕过前置核验。证据见[完整导入产品编排](验证/2026-10-18-完整导入产品编排.txt)。

### 22.13 Tauri 命令、事件和前端状态合同

I393 工作区刷新与导航合同（2026-11-13，P14/R10/S5/S7）：全局刷新仅读取已有应用上下文、列表和状态，不负责配置发布。将刷新进行中与已有操作进行中分开记录，控件仍按两者之和防止重复读取或读写交叠；侧栏、路由与会话关闭的离开守卫仅阻止已有操作，未保存草稿仍须确认。卸载继续用原请求代次停止后续批次及忽略旧响应，不把已发出的后端读取当作已取消业务任务。刷新结束不能清除其他操作的保护。真实桌面即使尚未完成首次刷新或刷新失败，关闭也必须先执行 app_prepare_close；仍由原失败提示、重试和延迟强制退出流程处理恢复失败，不因 connected 尚未更新而直接销毁窗口。app_prepare_close 的结果为 RuntimeStatusView 或 null：上下文在窗口创建前同步初始化且不可变，仅上下文初始化失败、从未创建运行时或启动恢复任务时返回 null，前端不据此伪造运行状态；已存在上下文时仍执行原 CLI 退出检查和路由恢复，任何失败继续阻止关闭。数据库恢复发布后仍使用失败上下文，必须正常退出并由新进程加载恢复库。刷新按钮和读屏状态须区分刷新与操作；原提交、草稿确认、路由恢复和长任务取消合同保持。验收以暂停实际刷新响应，验证侧栏/直接 hash/历史和会话返回，以及草稿取消/确认、真实提交阻止离开、刷新中关闭及恢复失败重试；显式 IPC 替身与真实桌面证据分开记录。不扩大工具或上游资格，不新增依赖、IPC 或迁移。

I383 编码前合同（2026-11-10，通用长任务控制）：普通阻塞工作维持最多8个活动调用；新增独立最多4个短控制调用。两类容量用独立Semaphore且不排队，满载返回稳定LockBusy，不能无界spawn_blocking。许可移入真实阻塞闭包直到其成功、失败或panic退出；前端调用future被丢弃不提前释放许可，也不等同业务任务取消。仅通用操作状态/同步状态/取消、CLI单安装及批次状态/取消、项目准备取消使用控制通道；这些入口不得下载、扫描目录、执行CLI或发布文件，原主窗口权限及领域归属、持久取消和不可中断事务仲裁保持。项目准备取消原独立短任务改为同一有界控制通道。普通队列满载不阻止控制通道，控制通道也满时明确提示稍后重试，不承诺抢占数据库/运行锁或无等待时延。测试须以真实8/4容量暂停阻塞闭包，验证跨通道独立、满载拒绝不执行副作用、查询/持久取消、错误/panic及调用future中断后的许可寿命；真实Tauri窗口和跨平台联合另验。无新增IPC、依赖、迁移或外部投影资格。

I35 导入准备、I36 元数据事务及 I38～I42 资源恢复/联合执行合同位于第 22.12 节。I42 开放经过有效预览、审查及显式授权的受管导入命令，不注册可绕过资源恢复/关联授权的底层执行 IPC。

完整导入新增六个主窗口命令：`portable_snapshot_import_review`（审查）、`portable_snapshot_import_execute`（执行）、`portable_snapshot_import_resume`（继续）、`portable_snapshot_import_rollback`（明确 confirmed 后放弃）、`portable_snapshot_import_status`、`portable_snapshot_import_pending`。前三个使用有界二进制参数帧；执行/继续返回父状态及可选真实 I41 子收据，未提交、取消或回滚无成功收据。父操作登记之前可由运行令牌取消，但状态读取仍可能 not_found；父操作登记后以持久化状态和收据为权威。具体输入 DTO、预算、阶段中断和恢复要求以 §20.2 I42 为准。I51 在执行请求增加可选 `remoteSource: RemoteImportSource { protocol, download, snapshotId, manifestSha256 }`（JSON 使用 camelCase），状态和待恢复视图返回同一来源或 null；历史本地导入请求省略该字段，摘要保持兼容。来源验证、目标预约、失败及恢复边界见 §20.2 I51；继续/回滚不接受替换来源。

I52 双向同步另增六个主窗口命令：`sync_merge_review` 接收 `{plan,remoteSource}` 与原 ZIP，返回 `{importReview,mergedContentSha256}`；`sync_execute_v2` 接收 `{operationId,importRequest,expectedContentSha256,confirmNoEmbeddedCredentials,confirmReplaceRemote}` 与原 ZIP；`sync_execution_resume` 只接受原 `{operationId,confirm:true}` 及准备阶段所需的同哈希 ZIP。三者复用 I42 小端 u32 参数长度帧，JSON ≤4 MiB、归档 ≤64 MiB；不接受 JSON 明文归档或任意目标路径。`sync_execution_status`、`sync_execution_pending` 返回 `SyncExecutionView`，包含持久父状态、本机导入视图、可选原远端发布 journal、冻结/放弃方向与来源；`sync_execution_abandon` 要求 `{operationId,confirmed:true}`。执行/恢复持有父运行租约及协议并发槽位，只有真实本机收据和远端 Completed 才将父落为 completed。普通导入待恢复列表过滤双向父管理的导入子，前端在独立 `/sync/run` 处理父与两端结果。旧 `sync_execute` 保留稳定 unsupported_version，提示使用具备完整来源/选择/授权的 V2，不自动升级旧请求。

所有命令都返回 `Result<T, CommandError>`。配置相关命令的输入和输出固定为：

| 命令 | 输入 | 输出 | 语义 |
| --- | --- | --- | --- |
| `provider_switch`、`tool_set_mode`、`routing_switch_provider` | `ConfigWriteRequest` | `OperationAccepted { operation_id, status }` | `provider_switch` / `routing_switch_provider` 仅更新已有内部 routing/aggregation 绑定，不投影原生凭据；`tool_set_mode` 仅提交内部模式并返回 `committed_pending_native_projection`，不创建无恢复入口的 pending 文件操作 |
| `provider_direct_preview` | `selection: DirectProviderSelection` | `DirectProviderPreview` | 主窗口；已核实生产契约、平台/精确版本、模型及凭据来源均满足后，返回只读脱敏差异和重启要求，不写文件/备份 |
| `provider_direct_switch` | `request: DirectProviderSwitchRequest` | `OperationAccepted` | 主窗口；确认后沿 I56 原生投影、加密恢复点/重算及联合提交管线执行；失败保留 pending，历史结果只重放收据，不把正式门禁拒绝当作成功 |
| `operation_status` | `{ operation_id }` | `OperationStatusResponse`（phase、result、各文件 before/actual/after 哈希、revision、cleanup_status、runtime_status） | 读取持久化权威状态，不依赖事件 |
| `task_cancel` | `TaskCancelRequest { operation_id }` | `OperationStatusResponse` | 只设置持久化取消请求；不可中断边界返回当前状态 |
| `tool_detect` | `{ tool_id }` | `ToolDetection[]`（路径、版本、契约状态、解析状态、只读原因） | 只读发现；未核实版本不得写入 |
| `tool_read_config` | `{ tool_id }` | `ToolConfigReadView`（配置路径标识、原始哈希、契约声明的受管字段、只读原因） | 读前重新校验文件哈希；未知字段不通过 IPC 返回 |
| `backup_restore` | `{ backup_id, target, operation_id, confirm }` | `DatabaseRecoveryResult`，恢复仍走发布状态机 | 解密、校验、冲突和发布均可恢复；仅 bootstrap 数据库未成功初始化时允许执行 |
| `webdav_upload_start` | `WebdavUploadRequest { remote, export_review_operation_id, expected_content_sha256, confirm_no_embedded_credentials, confirm_replace_remote }` | `WebdavUploadView` | 主窗口；本机/远端审查未过期且全部确认才准备，生成完整归档并以原子计划执行条件发布；同 ID 只查历史 |
| `webdav_upload_status` / `webdav_upload_pending` | `operation_id` / `{}` | `WebdavUploadView` / `WebdavUploadView[]` | 主窗口；查询持久状态与待核验记录，不发送网络写入 |
| `webdav_upload_resume` | `operation_id, confirm` | `WebdavUploadView` | 主窗口；原目标/revision/计划/归档恢复，重查内容与凭据，先读后判；已完成只返回历史收据 |
| `sync_archive_list` | `cursor: Option<String>, limit: u32` | `SyncArchivePage` | 主窗口；每页 1～200，创建时间/预留发布 ID 游标 ≤256 字节；I53 合并已登记发布及未登记远端发布的双向父来源，syncOperationId/null publicationStage 明确区分，不声称文件仍存在 |
| `sync_archive_cleanup` | `ArchiveCleanupRequest { operation_id, publication_operation_id, sync_operation_id?, expected_revision, archive_sha256, archive_size, confirm }` | `ArchiveCleanupView` | 主窗口；仅终态无恢复依赖的本地最终归档；父来源明确携带原 sync ID 并核对实际本机终态，旧来源省略该字段；核验可取消，删除意图后不可中断，同 ID 只查历史 |
| `sync_archive_cleanup_status` / `sync_archive_cleanup_pending` | `operation_id` / `{}` | `ArchiveCleanupView` / `ArchiveCleanupView[]` | 主窗口；真实持久状态，待完成列表最多 64，超限按 ID 查询，不自动恢复删除 |
| `sync_archive_cleanup_resume` | `operation_id, confirm` | `ArchiveCleanupView` | 主窗口；显式继续原删除意图、原路径/哈希；缺失记 already_absent，不重复计释放字节；完成重放无文件副作用 |
| `sync_incoming_list` | `cursor?: string, limit: 1..100` | `IncomingPage` | 主窗口；仅关联完整导入的暂存，按创建时间/父 ID 分页，返回计划摘要/数量及保护状态，不返回路径或正文 |
| `sync_incoming_cleanup` | `IncomingCleanupRequest { operation_id, import_operation_id, stage_id, expected_stage_sha256, confirm }` | `IncomingCleanupView` | 主窗口；I50 终态与全部引用核验，预约清理、逐文件持久结果，同 ID 只查历史 |
| `sync_incoming_cleanup_status` / `sync_incoming_cleanup_pending` | `operation_id` / `{}` | `IncomingCleanupView` / `IncomingCleanupView[]` | 主窗口；仅权威状态和确认删除/缺失计数，待完成最多 64 项，超限按 ID 查询 |
| `sync_incoming_cleanup_resume` | `operation_id, confirm` | `IncomingCleanupView` | 主窗口；继续原删除意图，已登记删除项重新出现则停止，缺失不虚报释放量，不重新创建 stage |
| `webdav_snapshot_review` | `WebdavSnapshotRequest { operation_id, target_id, expected_revision, confirm }` | `WebdavSnapshotReview` | 主窗口；只读远端最新 ADIX/1，十分钟审查，空远端明确无快照；新 ID，不保存凭据或原始正文 |
| `webdav_snapshot_download` | `WebdavSnapshotDownloadRequest { source, review_operation_id, expected_head_sha256 }` | 二进制 ADSN/1 | 主窗口；前后强 ETag 条件读索引，完整校验及秘密检查；终态事务取消优先，失败不返回字节；下载完成后仍需 I42 本机导入 |
| `app_get_runtime_status` | `{}` | `RuntimeStatusView`，不得用 UI 缓存代替 | 仅返回运行时权威状态 |

列表命令统一使用 `{ cursor: Option<String>, limit: u32 }`，`limit` 强制在 1～200；写入命令不接受前端生成的完整配置文本，只接受领域输入和 revision。事件固定包含 `event_id`、`operation_id`（适用时）、`revision`、`occurred_at`、`status` 和脱敏 `error`；前端收到旧 revision 丢弃，窗口恢复焦点必须重新调用权威状态命令。

`backup_restore` 按 I23 决议执行。命令在数据库未成功初始化时由 bootstrap 入口读取固定候选目录；数据库已打开或目标不是 `primary_database` 时拒绝。成功发布后返回 `OperationAccepted` 风格的 `DatabaseRecoveryResult`（`operation_id`、`status`、`requires_restart`、候选哈希和隔离状态），前端必须提示重启，不能把当前进程状态显示为已恢复。

其余命令的输入／输出类型固定如下；类型名称必须在 Rust domain、Command 和 `src/api.ts` 三处保持一致：

| 命令组 | 请求类型 | 成功返回类型 | 写入语义 |
| --- | --- | --- | --- |
| `provider_list` | `ListRequest` | `Page<ProviderView>` | 只读 |
| `provider_create`、`provider_update` | `ProviderWriteRequest` | `ProviderView` | 非敏感字段事务；凭据走 credential pending |
| `provider_delete` | `ProviderDeleteRequest` | `OperationAccepted` | 引用检查通过后删除 |
| `provider_import_live` | `ToolImportRequest` | `ImportPreview` 或 `ImportResult` | 默认预览，确认后写入 |
| `provider_test_connection` | `ConnectionTestRequest` | `ConnectionTestResult` | 不修改配置；凭据只在请求内存中 |
| `tool_get_binding` | `ToolId` | `ToolBindingView` | 只读并重新核实文件哈希 |
| `routing_get_config`、`routing_update_config` | `ToolId`、`RoutingConfigPatch` | `RoutingConfigView` | 更新仅限约束字段 |
| `routing_start`、`routing_stop` | `RoutingControlRequest` | `RuntimeStatusView` | 停止遵循第 22.10 节 |
| `routing_get_status`、`routing_get_health`、`routing_get_logs` | `RuntimeQuery` | 对应只读 View | 日志脱敏、分页 |
| `settings_get`、`settings_update` | `SettingsQuery`、`SettingsWriteRequest` | `SettingsView` | 仅更新非敏感设置并按 revision CAS |
| `backup_list`、`backup_create` | `BackupQuery`、`BackupCreateRequest` | `Page<BackupView>`、`OperationAccepted` | 备份策略和加密模式按第 22.9 节执行 |
| `mcp_list`、`prompt_list`、`skill_search` | `ListRequest` 或检索请求 | 分页 View | 只读 |
| `hermes_memory_read` | 无路径/正文输入 | HermesMemoryView | I121/I173 主窗口；当前 profile 的两文件整批凭据安全检查，不在失败时返回部分正文 |
| `hermes_memory_write` | HermesMemoryWriteRequest { operationId, kind, expectedHash?, content, confirm } | HermesMemoryWriteResult | I141/I173 主窗口；精确版本门禁、确认与 CAS、凭据锁→备份锁→目标锁、加密恢复点、原子发布和事务收据，失败保留原 ID 恢复依据 |
| `hermes_memory_status` | operationId: UUID v4 | HermesMemoryWriteStatus { operation, kind, pathId, expectedHash?, contentHash } | I173 主窗口只读数据库元数据；核对工具/原请求/固定版本/文件计划/终态收据，不读外部目标或密钥链；旧缺少 beforeHash 的任务拒绝专用核验但保留通用恢复入口 |
| `skill_github_directories`、`skill_github_directories_cancel` | `SkillGithubDirectoriesRequest`、UUID v4 操作 ID | `SkillGithubDirectoriesView`、`bool` | 主窗口；I168 固定 GitHub 树只读发现、无正文下载/持久化/执行；取消仅作用于原活动发现 |
| `skill_source_resolve` | `SkillSourceResolveRequest { operationId, candidateId }` | `SkillSourceResolveView` | 主窗口；I169 仅 UUID v4 与受限 owner/repo/skill；固定 GitHub 元数据和目录树，只读且不携带凭据；无效输入、占用、超时、上游拒绝、格式异常和取消返回稳定错误；共享上行原 ID 取消命令，不持久化或重放来源检查 |
| `mcp_import`、`mcp_save`、`mcp_set_enabled`、`mcp_sync`、`prompt_save`、`prompt_sync`、`skill_install`、`skill_sync` | 对应 `ResourceWriteRequest` | `OperationAccepted` | 统一配置发布管线 |
| `skill_update` | `SkillUpdateRequest { operationId, action, targetList, confirm }` | `SkillUpdateResult` | I171 沿用原真实批次接口和原 ID；1～100 项，取消/恢复与发布检查点按 §12.3，不以接口返回代替持久状态核对 |
| `skill_update_status` | `operationId: UUID v4` | `SkillUpdateStatusView { operation, action, targetList, itemList, canResume }` | I171 主窗口只读；同一 SQLite 快照核对 app 级批次与原请求哈希，旧终态 targetList=null 仅展示，不重发工作或构造恢复 |
| `skill_update_list` | `SkillUpdateListQuery { cursor?: UUID v4, limit: 1～50, pendingOnly }` | `Page<SkillUpdateHistoryView { task: SkillUpdateStatusView, createdAt, updatedAt }>` | I172 主窗口只读；created_at/operation_id 降序 keyset，游标与逐项状态同事务核验；旧终态只读，损坏批次拒绝，不执行网络或恢复 |
| `mcp_tool_sync_preview`、`mcp_tool_sync_execute` | `McpToolSyncSelection`、`McpToolSyncRequest` | `McpToolSyncPreview`、`OperationAccepted` | 主窗口；I113 精确范围、双版本/文件哈希/CLI 修订、原 ID 与加密恢复 |
| `mcp_tool_batch_preview`、`mcp_tool_batch_execute` | `McpToolBatchSelection`、`McpToolBatchRequest` | `McpToolBatchPreview`、`OperationAccepted` | 主窗口；I114 同工具 1～32 个不同服务，一次发布、全部绑定/快照/归属/终态同事务；未核实工具不写入 |
| `prompt_source_preview`、`prompt_source_reimport` | `PromptSyncSelection`、`PromptSyncRequest` | `PromptSourcePreview`、`PromptSourceResult` | 主窗口；I116 已知完整段落集合、双摘要/CLI 修订；文件不改写，正文/来源/顺序/文件快照/归属/非敏感收据同事务；原 ID 幂等 |
| `prompt_tool_sync_preview`、`prompt_tool_sync_execute` | `PromptSyncSelection`、`PromptSyncRequest` | `PromptSyncPreview`、`OperationAccepted` | 主窗口；I115 固定工具/目标、全部来源摘要/文件哈希/CLI 修订，目标全部启用段落一次发布；加密恢复、完整文件快照/归属/收据同事务及原 ID 回滚 |
| `session_index` | `SessionIndexRequest { operation_id, tool_id, relative_path, confirm }` | `SessionIndexResult` | 仅已核实会话契约允许执行；增量游标、尾指纹和解析错误持久化 |
| `session_index_status` | `operation_id: UUID v4` | `SessionIndexTaskView { request, status, result? }` | I178 同一只读 SQLite 快照核对 session 归属、来源与原结果；不读日志、CLI 或凭据，不隐式恢复 |
| `session_index_latest` | `tool_id: ToolId, relative_path: string` | `SessionIndexTaskView?` | I178 同来源优先活动批次，再按登记顺序选最近；损坏或归属不一致拒绝，不执行索引 |
| `session_search`、`session_get`、`session_messages` | `SessionQuery`、`SessionId`、`SessionMessageQuery` | `Page<SessionView>`、`SessionView`、`Page<SessionMessageView>` | 只读；详情首批消息有上限并按 sequence 游标续读，解析不完整需标记 |
| `session_outline` | `SessionOutlineQuery` | `Page<SessionOutlineEntry>` | 只读；整个已索引会话按 sequence 分页，每页最多 200 项，仅返回最多 120 字符摘要，无 metadata 或外部文件读取 |
| `session_discover_report` | 无 | `SessionDiscoveryReport` | 只读；固定四来源独立发现，原生来源进一步按目录项隔离；返回已确认候选及来源/错误码/可空不透明 entryId，不返回原始路径；数据库错误整次失败，未确认历史记录不标为 missing |
| `session_message_window` | `SessionMessageWindowRequest` | `SessionMessageWindow` | 只读；同一数据库快照核对会话/锚点，最多 24 个前序和含锚点的 26 个后序事件；归属不符或已删锚点返回 not_found |
| `session_directories` | `SessionDirectoryQuery` | `Page<SessionDirectoryView>` | I226；整个索引的目录候选，文本子串查询、稳定 ID 键集分页，不依赖当前会话页 |
| `session_export_markdown` | `SessionExportRequest` | `ExportArtifact` | 导出不含凭据 |
| `session_delete_preview` | `SessionDeletePreviewRequest` | `SessionDeletePreview` | I179 同一只读快照返回实际会话/消息/来源、来源标识及摘要，拒绝重复或损坏选择；不删除数据 |
| `session_delete` | `SessionDeleteRequest` | `OperationAccepted` | I179 仅删除会话/消息索引，同来源范围可重置游标；原始日志、缓存、历史用量及去重记录保留。原请求/预览/结果同事务提交，原ID仅相同规范化请求可幂等 |
| `session_delete_status` | `operation_id: UUID v4` | `SessionDeleteTaskView { operation, request?, preview?, result }` | I179 同一只读SQLite快照核对session归属、原请求和实际完成收据，不读外部日志/CLI/密钥链，不隐式重试；旧无原请求记录只读 |
| `usage_summary`、`usage_details` | `UsageQuery` | `UsageSummaryView`、`Page<RequestLogView>` | 读已知值并保留未知标记 |
| `usage_request_detail` | `attempt_id: UUID` | `UsageRequestDetailView` | 同一只读快照查询现存逻辑请求重试；跨 Provider 不受列表筛选影响，超 200 条或归属冲突明确失败，不重发上游 |
| `pricing_get`、`pricing_update` | `PricingQuery`、`PricingPatch` | `PricingView` | 用户价格优先，不改历史快照 |
| `pricing_update_status` | `operation_id: UUID v4` | `PricingUpdateTaskView { operation, request?, result }` | I180 同一只读SQLite快照核对价格原请求、归属与完成收据；不读当前价格、外部文件或网络，旧收据只读不授权重试 |
| `pricing_import_preview`、`pricing_import_cancel` | `operation_id: UUID v4` | `PriceImportPreview`、`bool` | 明确下载固定models.dev公开目录并持久预览；仅下载阶段可取消，已有预览只返回原收据 |
| `pricing_import_apply` | `PriceImportRequest` | `PriceImportResult` | 同一事务核对原预览及价格修订，更新价格并保存完整原选择、摘要和结果；完整相同原ID幂等，旧无请求收据不可重试 |
| `pricing_import_preview_status`、`pricing_import_status` | `operation_id: UUID v4` | `PriceImportPreviewTaskView`、`PriceImportTaskView` | I181只读单快照核对归属、终态、原预览、请求和结果，不联网或读取当前价格；已存在导入依赖预览缺失返回损坏错误，不能当作导入任务not_found |
| `project_list`、`project_save`、`project_apply` | 项目请求类型 | `Page<ProjectView>`、`OperationAccepted` | 应用快照走发布管线 |
| `sync_preview` | `SyncRequest` | `SyncPreview`（status、conflictCount、manifestHash?、remoteSnapshotId?、localContentSha256 及原请求摘要） | I49 主窗口只读索引身份预检；无完整内容一致性或写入授权，不执行远端修改 |
| `sync_execute` | `SyncRequest` | `OperationAccepted` | 旧合同缺少来源/逐项选择/合并授权，稳定返回 unsupported_version，提示使用 V2 |
| `sync_merge_review` | Raw `{plan,remoteSource}` + ZIP | `SyncMergeReview` | I52 主窗口逐项合并及关联审查，返回最终内容摘要，无配置写入 |
| `sync_execute_v2` | Raw `SyncExecutionRequest` + ZIP | `SyncExecutionView` | I52 冻结完整归档、本机联合提交、原 head 条件发布；保留两端独立收据 |
| `sync_execution_resume` | Raw `{operationId,confirm:true}` + 可选同哈希 ZIP | `SyncExecutionView` | 仅恢复原父子/冻结归档，不采集后续本机修改，不改变来源或授权 |
| `sync_execution_status`、`sync_execution_pending` | 原 `operationId`、无参数 | `SyncExecutionView`、数组 | 读取原父子状态，部分成功不表示整体成功 |
| `sync_execution_abandon` | `{operationId,confirmed:true}` | `SyncExecutionView` | 持久放弃方向；本机未提交恢复原文件，已提交保留；远端结果未知时拒绝 |
| `sync_status` | `operation_id` UUID | `SyncStatusView` | 查询已登记 sync 操作的脱敏持久状态，不以缺失记录表示成功 |
| `export_snapshot` | 无参数 | `SnapshotExportArtifact` | 生成 ADSN/1 ZIP；当前只导出 Provider、MCP、Prompt、项目白名单，不含凭据和设备绝对路径 |
| `import_snapshot` | `SnapshotImportRequest` | `SnapshotImportResult` | 旧本地四类子集先校验归档与哈希再预览；支持 `keep_local` 和 I25 `ask_each` 显式双哈希保留/替换，四类元数据及父／子操作结果同事务提交；不导入 portable 完整资源 profile |
| `portable_snapshot_preview` | Raw ZIP ≤64 MiB；Header `x-agent-dock-preview=true`、`x-agent-dock-operation` UUID v4、`x-agent-dock-sha256` 小写 SHA-256 | `PortablePreviewPage` 首 50 项 | 仅主窗口；校验完整 portable profile 和本机实体，持久化摘要收据并缓存无正文详情；同 ID 不重建，取消/失败清理，重启要求重新选文件；无配置写入或确认导入 |
| `portable_snapshot_preview_page` | `PortablePreviewQuery { operation_id, cursor?, limit, kind?, state? }` | `PortablePreviewPage` | 仅主窗口；1～200 项，游标绑定摘要和筛选，过期/已清除返回 not_found；版本使用十进制文本 |
| `portable_snapshot_preview_forget` | `{ operation_id }` UUID v4 | `()` | 仅主窗口；只清除终态内存缓存，不删除持久化操作收据；清除不存在缓存幂等，运行中拒绝并要求先取消 |
| `portable_snapshot_export_review` | `{ operation_id }` UUID v4 | `PortableExportReview` | 仅主窗口；采集真实完整 profile 并检查受管凭据及认证语法，只返回摘要/计数/时间，10 分钟到期；密钥链不可核实、pending 或预算不足停止 |
| `portable_snapshot_export_download` | `PortableExportRequest { operation_id, review_operation_id, expected_content_sha256, confirm, confirm_no_embedded_credentials }` | Raw ZIP ≤64 MiB | 仅主窗口；新 ID、完成清单与两项显式确认必须齐全；重采集/重查摘要和凭据后编码，终态提交成功才返回；取消后前端丢弃迟到字节，不将收据当作可恢复的文件 |
| `cli_list`、`cli_check_update`、`cli_install`、`cli_update` | CLI 请求类型 | `Page<CliView>`、`CliOperationResult` | 固定可执行文件和参数数组 |
| `cli_check_latest`、`cli_cancel_check` | `CliLatestRequest { operation_id, query: CliQuery }`、`operation_id` | `Page<CliView>`、`bool` | 仅主窗口；UUID v4；固定三个 npm latest 来源；单批120秒预算、可取消、逐项失败；取消无活动返回false，见I69 |
| `cli_batch_review` | `CliBatchReviewRequest { operation_id, executable_list }` | `CliBatchView` | 仅主窗口；UUID v4；1～3 个不重复的固定工具；先登记子 UUID/顺序，后台逐项审查；原 ID 变参拒绝，同参只读取原结果；共用安装运行槽与目标锁，最多 10 个待处理批次 |
| `cli_batch_start` | `CliManagedInstallRequest { operation_id, expected_revision: 0, confirm: true }`、`resume: bool` | `CliBatchView` | 首次执行须完成审查；恢复须 recovery_required，原 ID/原阶段不变；共用原 Codex 升级执行器及十分钟首次确认期，完成项不重做；不接受前端 URL、命令或路径 |
| `cli_batch_status`、`cli_batch_list` | `operation_id` / `cursor?: UUID v4, limit: 1..50, pendingOnly?: bool` | `CliBatchView` / `Page<CliBatchView>` | 仅读 SQLite 元数据；核对子任务归属、冻结清单与完成收据；created_at/UUID 降序游标；可筛选四类待处理状态，默认全部；普通安装列表不混入批次子任务 |
| `cli_batch_cancel` | `operation_id: UUID v4` | `CliBatchView` | 登记原批次取消意图；活动子任务等待安全边界，已完成/无需更新/不支持结果保留；无本进程 worker 时仍先取得跨进程目标锁再收尾；已取消原 ID 幂等重放；通用 task_cancel 和单安装取消不可越过批次 |
| `quota_get`、`account_authenticate`、`account_refresh` | 账号请求类型 | `QuotaView`、`CredentialOperationView` | 无数据源或结果未知时显示 `unknown` |

所有 `*WriteRequest` 必须包含调用方生成的 `operation_id`、对象 revision（无 revision 的新对象使用 0）和显式确认标记；服务端重新读取数据库与文件后才接受。所有分页 View 必须返回 `next_cursor` 和 `has_more`，禁止使用总数推断未加载数据。

`OperationStatusResponse` 对配置发布和其他长任务使用同一结构；非配置任务的 `phase` 使用其领域枚举，`files` 为空但进度、取消、远端 ETag、清理状态和错误仍必须可查询。`CommandError.details` 只允许固定字段（`field_errors`、`current_revision`、`expected_revision`、`path_id`、`operation_status`、`retry_after_seconds`），禁止透传任意 JSON。

上表引用的 `ProviderWriteRequest`、`ProviderDeleteRequest`、`ToolImportRequest`、`ConnectionTestRequest`、`RoutingConfigPatch`、`SessionQuery`、`SessionDeleteRequest`、`UsageQuery`、`PricingPatch`、`Project*Request`、`Cli*Request`、`Quota*Request` 和各 View 必须在实现前以同样方式定义字段、大小限制、敏感字段白名单和稳定错误映射；不得以未约束的 `serde_json::Value` 直接穿透业务层。示例中的 `Value` 仅表示经过命令专属 schema 校验后的内部值，校验失败返回 `invalid_input`，不能作为省略类型定义的实现许可。

#### 22.13.1 请求 DTO 最小字段合同

以下字段是命令 DTO 的最小合同；实现可以增加经过评审的非敏感字段，但不得删除字段、放宽枚举或把其替换成裸 `String`／`serde_json::Value`。所有 `operation_id` 必须为 UUID v4，`expected_revision` 使用 `u64`，`confirm` 必须由用户动作显式设置为 `true`。凭据正文、完整配置文本、Shell 命令字符串和任意 JSON 均不得作为 DTO 字段。

| DTO | 最小字段与约束 |
| --- | --- |
| `ProviderWriteRequest` | `operation_id`、`provider_id`、`expected_revision`、`patch: ProviderPatch`、`credential_changes: CredentialSlotChange[]`、`confirm`。`ProviderPatch` 只允许显示名、分类、`auth_type`、`base_url`、模型 ID、能力和非敏感 Header 名；凭据变更只含槽位、`set/clear/keep` 意图和 `credential_operation_id`，不含凭据正文。 |
| `ProviderDeleteRequest` | `operation_id`、`provider_id`、`expected_revision`、`confirm`；服务端必须先检查工具绑定、项目和路由引用。 |
| `DirectProviderSelection` / `DirectProviderSwitchRequest` | selection 仅含 `tool_id`、`provider_id`、`model_id`、`expected_provider_revision`、可空 `expected_binding_revision`、64 个十六进制字符的原文件 SHA-256 `expected_config_hash`；null 表示无绑定，0 表示已有第零版。执行外层携带 `operation_id` UUID v4 和 `confirm=true`；拒绝未知字段、物理路径、补丁、秘密正文。 |
| `ToolImportRequest` | `operation_id`、`tool_id`、`path_id`、`expected_file_hash`、`confirm`；只导入契约声明的字段，哈希变化返回 `external_modified`。 |
| `ConnectionTestRequest` | `provider_id`、`expected_revision`、`timeout_seconds`（1～60）、`credential_slot` 或 `credential_operation_id`；凭据仅在内存中读取，不能回显或写入日志。 |
| `RoutingConfigPatch` | `expected_revision`、`max_attempts`（1～3）、`first_byte_timeout_seconds`、`idle_timeout_seconds`、`logical_timeout_seconds`、`failover_enabled`、`circuit_failure_threshold`、`circuit_open_seconds`；所有时长有上下限，不能修改结果未知和非幂等重试规则。 |
| `RoutingControlRequest` | `operation_id`、`tool_id`、`expected_revision`、`action: RoutingAction`（`start/stop/reset_circuit`）、`confirm`；停止和恢复遵循第 22.10 节。 |
| `RuntimeQuery` | `tool_id`、`cursor`、`limit`、`from_utc`、`to_utc`、`include_health`、`include_logs`；日志查询必须分页、限时并按第 22.16 节脱敏。 |
| `SettingsQuery` / `SettingsWriteRequest` | 查询使用 `SettingsScope`；写入使用 `expected_revision`、`patch: SettingsPatch`、`confirm`。`SettingsPatch` 仅允许 `theme`、`language`、`listen_port`、`backup_policy`、`restore_intent` 等有限字段，禁止任意 JSON。 |
| `BackupQuery` / `BackupCreateRequest` | 查询使用 cursor、limit、对象类型和时间范围；创建使用 `operation_id`、`target: BackupTarget`、`storage_mode: BackupStorageMode`、`confirm`。目标和存储模式使用枚举，不接受任意文件路径或口令字段。 |
| `SessionQuery` | `cursor`、`limit`（1～200）、`tool`、`project_id`、`from_utc`、`to_utc`、`title_query`、`directory_id`、`message_query`、`session_id`、`source_session_id_query`；查询字符串有长度上限，目录只使用 `directory_id`，不接受任意本地路径。内部 `session_id` 精确匹配，原始工具会话 ID 使用受限不区分大小写包含匹配。 |
| `SessionDeleteRequest` | `operation_id`、`session_id_list`、`file_id_list`、`index_scope: SessionIndexScope`、`confirm`；必须明确原始文件、缓存和索引范围，不能用“全部”隐式扩展范围。 |
| `UsageQuery` | `cursor`、`limit`、`from_utc`、`to_utc`、`tool`、`provider_id`、`model_id`、`data_source: UsageDataSource`；日边界固定 UTC，未知用量保留 `unknown_count`，不能转换成零。 |
| `PricingPatch` | `model_id`、`input_price_nano_usd`、`output_price_nano_usd`、`cache_read_price_nano_usd`、`cache_write_price_nano_usd`、`expected_revision`、`confirm`；价格为非负定点整数，更新不改历史用量快照。 |
| `ResourceWriteRequest` | `operation_id`、`resource_kind`、`resource_id`、`intent: ResourceWriteIntent`（`create/update/delete/enable/disable/sync`）、`expected_revision`、`patch`（按资源类型的 allowlist）、`confirm`；MCP／Prompt／Skill 的凭据只引用槽位。 |
| `ProjectQuery` / `ProjectSaveRequest` / `ProjectApplyRequest` | 查询使用分页和项目 ID；保存使用 `operation_id`、`project_id`、名称、相对目录标识、快照 DTO、`expected_revision`、`confirm`；应用使用 `operation_id`、`project_id`、`snapshot_id`、可选 `expected_project_revision` / `expected_current_state_hash`、可选逐项 `resolution_list`、冲突策略和 `confirm`；主窗口预检/确认均提交展示项目版本，确认冻结预检摘要，响应含可选 `configurationDiff`、决议选项/回显与已核对标记，见 I292/I293/I294；不得携带绝对目录或完整配置文本。 |
| `SyncRequest` | `operation_id`、`direction: SyncDirection`（`pull/push/bidirectional`）、`conflict_policy: ConflictPolicy`（`preview_only/keep_local/replace_local/ask_each`）、`target: SyncTarget`、`snapshot_id`（I49 只读预检中为预期远端 UUID v4，不代表本机内容或写入授权）、`confirm`；目标只能是已登记的 WebDAV／S3 配置 ID，禁止裸 URL。 |
| `ExportSnapshotRequest` / `ImportSnapshotRequest` | 导出使用 `snapshot_id`、`include_resources`、`confirm`；导入使用 `operation_id`、快照文件句柄、`preview_only`、逐对象 `conflict_selections`、`confirm`。导入先校验 `ADSN/1`，不接受直接写数据库或替换 SQLite 文件。 |
| `CliQuery` / `CliInstallRequest` / `CliUpdateRequest` | 使用固定 `executable: CliExecutable`、`channel: CliChannel`、`args: Vec<ValidatedArg>`、`timeout_seconds`、版本或下载源 ID、`operation_id`、`confirm`；参数必须是数组，禁止 Shell 字符串和未登记可执行文件。 |
| `QuotaQuery` / `AccountAuthenticateRequest` / `AccountRefreshRequest` | 查询使用 `provider_id`、`account_id`、时间范围；认证和刷新使用 `operation_id`、`provider_id`、`credential_slot`、`timeout_seconds`、`confirm`。令牌正文只通过密钥链或一次性安全输入句柄传递。 |

`RoutingAction`、`BackupTarget`、`BackupStorageMode`、`SyncDirection`、`ConflictPolicy`、`SyncTarget`、`ResourceWriteIntent`、`SessionIndexScope`、`UsageDataSource`、`CliExecutable`、`CliChannel` 和 `ValidatedArg` 均为受限领域类型。`SettingsWriteRequest.patch`、`ResourceWriteRequest.patch` 以及同步、快照和 CLI 字段在 Command 边界完成 schema 校验；未知枚举、超限字符串、重复 ID、时间范围反转和未登记目标统一返回 `invalid_input`。

#### 22.13.2 返回 View 最小字段合同

View 只返回展示和后续查询所需的字段；除非表中明确标记，均不含凭据正文、完整请求体、认证 Header、原始配置文本或设备绝对路径。带 `revision` 的 View 只能用于下一次 CAS，前端不得自行递增；带哈希的字段是服务端读回值，不能由 UI 计算后覆盖。

| View | 最小字段 | 敏感性、持久化和未知值规则 |
| --- | --- | --- |
| `ProviderView` | `provider_id`、名称、分类、`auth_type`、`base_url`、模型 ID、能力、`revision`、`route_eligibility`、`verification_state`、凭据槽位状态 | 只返回槽位和状态，不返回凭据；可持久化展示；未知资格和验证状态必须原样显示。 |
| `ToolDetection` | `tool_id`、`path_id`、版本、契约版本／状态、解析状态、`config_hash`、`read_only_reason`、`restart_required` | 路径以 `path_id` 和受控显示名为主；实际文件哈希可保存用于冲突检查；未核实版本只能只读。 |
| `ToolBindingView` | `tool_id`、模式、provider ID／顺序、投影摘要、`revision`、`config_hash`、`runtime_status`、`restart_required` | 不返回完整投影文本；配置哈希是实际读回值；运行时未确认必须显示 `unknown`。 |
| `RoutingConfigView` | `tool_id`、尝试次数、三类超时、故障转移、熔断阈值和状态、`revision` | 不返回 route token；前端可持久化非敏感策略；超时和枚举由服务端规范化。 |
| `RuntimeStatusView` | 监听状态、回环地址、端口、活动工具、路由状态、直连恢复状态、最后错误码和时间 | 不含进程环境、令牌或上游 Header；实时状态不作为配置 revision。 |
| `OperationStatusResponse` | `operation_id`、种类、状态、阶段、进度、取消标记、`result`、文件状态及 before／actual／after 哈希、`revision`、`cleanup_status`、`runtime_status`、错误码 | 普通长任务 `result` 可为空；哈希和路径使用 `path_id`；只返回固定 `CommandError.details`。 |
| `BackupView` | `backup_id`、对象类型、`path_id`、创建和过期时间、大小、加密模式、可恢复性、引用状态、校验状态 | 不返回绝对路径、明文哈希或密钥链 account；可持久化索引状态，解密失败显示 `backup_unavailable`。 |
| `ImportPreview` | 快照 ID、格式版本、对象计数、资源计数、冲突列表、未知字段计数、哈希校验结果、需要确认的选择 | 不落库为已导入状态；冲突和未知对象必须可逐项选择，不能显示模拟成功。 |
| `SyncStatusView` | 同步 ID、方向、目标 ID、状态、远端 ETag、manifest 哈希、游标摘要、冲突计数、最后错误 | 不返回同步凭据；远端 ETag 只作恢复校验，不能由前端修改。 |
| `SessionView` | `session_id`、工具、标题、项目 ID、逻辑目录 ID、开始／结束 UTC、消息数、解析状态、来源文件哈希、删除状态 | 不返回未授权原始凭据或完整敏感文件；解析不完整必须带 `partial`／错误偏移。 |
| `RequestLogView` | 请求 ID、操作 ID、时间、工具、provider、模型、协议、状态码、错误码、首字节／总耗时、用量和重试次数 | 不含 URL 查询、请求体、响应体、认证 Header；未知用量使用可空字段和 `unknown` 标记。 |
| `UsageSummaryView` | UTC 时间范围、请求数、成功／失败数、输入／输出／缓存 token、成本、未知计数、数据源和聚合状态 | 历史快照不可被价格更新改写；缺失数据必须保留未知，不得显示零。 |
| `CliView` | 可执行文件枚举、发现状态、安装路径 ID、版本、渠道、权限状态、更新状态、`last_error`；候选含 `install_path_id`、`display_path`、`launcher_kind`、权限状态及source=path/agent_dock；可选managed含当前/前次准备UUID、revision、declaredVersion、status=files_verified/runtime_verified/verification_failed及errorCode；可选 `latest` 含固定 `packageName`/`sourceUrl`、UTC毫秒 `checkedAt` 和判别 `status=available`+`version` 或 `failed`+`errorCode` | I62 允许后端发现的实际入口绝对路径仅用于本机界面人工核对，不写入日志、导出或前端持久化；操作仍只接收受控 ID 并重新发现，不接受展示路径作为执行输入。不返回命令行环境或令牌；未确认来源只能检查，不能安装。I69只声明npm latest，不推定原生安装渠道；更新状态为update_available/up_to_date/installed_newer/unsupported_current_version/current_unknown/not_installed/ambiguous_installation/latest_unavailable/managed_unavailable；I73受管核实失败保留独立npm来源结果但不显示已安装最新版，文件核实不等于原生版本，不改变工具兼容版本门禁。 |
| `QuotaView` | provider／账号 ID、额度类型、剩余量、重置时间、采集时间、数据源、状态 | 无数据源为 `unknown`；不把未查询当作零，不返回账号凭据。 |
| `CredentialOperationView` | `operation_id`、provider／工具、凭据种类、状态、验证状态、`route_eligibility`、失败错误码、时间 | 永不含凭据正文；状态可持久化，失败和结果未知必须要求重新认证或补偿。 |

所有 View 的 `revision`、哈希、状态和未知标记都来自服务端权威查询；前端 Store 只缓存并显示，不得把缓存作为写入前置条件。`path_id`、凭据槽位和资源 ID 不能被拼接为文件路径、密钥链 account 或命令行参数，必须再次通过后端解析。

I57 原生直连产品页固定为独立 `/providers/switch`；Providers 与工具页携带公开选择身份进入，查询参数可记录原 operationId，不能携带路径/原文/认证正文。页面的后端预览、用户确认和执行状态为不同阶段：读到配置不等于可写，生成差异不等于已授权，files_published 不等于 committed；重复点击不创建第二次原生投影，未知结果沿原 ID 查询。草稿变化和目标工具切换接入现有离开/窗口关闭守卫，原生历史导航完整覆盖在统一守卫补齐前不得视为完成。

I58 路由草稿守卫使用 data hash router 的统一 useBlocker。未经明确丢弃不卸载编辑工作区；忙碌时拒绝导航且不停止后端。只有具备 record-operation 意图的直连页原位 REPLACE 可保留正在执行的工作区，路径、锚点和其他查询参数必须一致；用户普通导航与查询变化不能走此例外。同页关闭仍由 leave 决定，对话框不得在批准关闭之前自行隐藏。窗口/刷新守卫与 Router 分开，不能以浏览器验证声称 Tauri 窗口关闭已完成端到端验收。

### 22.14 开发顺序、完成定义和文档维护

各阶段的验收和能力开放必须按以下顺序推进，后一阶段不得绕过前一阶段的验收；阶段 0 未完成时允许的通用编码范围按第 20.2 节执行：

0. 外部证据台账、工具契约与固定夹具、四种协议夹具、威胁模型、依赖能力探测和阶段 0 门禁；
1. 基础类型、错误码、AppPaths、实例锁、SQLite v1 迁移和 Repository；
2. 密钥链、备份信封、原子写入器和 pending 状态机；
3. 工具契约加载、只读发现、字段补丁和已核实适配器；
4. Provider CRUD、配置发布、恢复、幂等查询和 UI 状态；
5. 路由、协议、重试、熔断和用量记录；
6. MCP、Prompt、Skills、项目快照、会话和统计；
7. 云同步、CLI、WSL、额度查询和跨平台验收。

阶段 0 的完成定义是：D03、D04、D07、D08、D09、D10、D16 各有已核实或明确拒绝的决议；每个可写适配器都有契约版本、来源证据、输入／输出夹具和失败错误码；备份、路由认证、CSP、不可信文本渲染和 FTS5 的最小安全测试通过。阶段 0 未完成时允许按第 20.2 节进行通用编码；未核实的外部能力仅可执行安全探测、只读发现或返回稳定的不支持错误，不得接通对应外部写入和上游副作用路径。I59 所述证据齐备的子范围可单独开放，不扩大其他范围或阶段 0 的验收结论，也不能通过 UI 占位或模拟成功绕过门禁。

每个后续阶段完成必须同时具备：对应需求映射、实现代码、成功和关键失败测试、日志脱敏测试、迁移验证、UI 实际状态查询验证和源码／官方依据记录。涉及第 14.4.5 节适用的界面开发时，同时记录 TypeUI 使用情况、设计基准及实际界面验证结果；不可用时按该节记录原因。没有契约证据的工具能力只能保留 `unverified`，不得为了通过 UI 流程返回模拟成功。文档、数据库迁移、契约文件、命令类型或错误码任一变更，都必须在同一提交中更新测试夹具和需求追踪表。

适配器夹具目录固定为 `src-tauri/tests/fixtures/<tool_id>/<contract_version>/<case>/`，每个 case 必须包含 `input`、`expected_projection`、`expected_unknown_preservation` 和 `metadata.json`；`metadata.json` 至少记录工具版本、平台、来源 URL 或源码路径、核实状态和预期重启状态。没有夹具的契约不得标记为 `verified`。

### 22.15 D01～D17 的编码默认值

下表给出所有待决编号在证据尚未取得时的可执行默认值。它们保证代码可以完整实现、编译和测试；外部证据取得后只能扩大已核实能力或新增契约版本，不能放宽安全失败基线。

| 编号 | 编码默认值 | 取得外部证据前的行为 |
| --- | --- | --- |
| D01 | 数据目录固定为程序目录下 `config`；I355 Windows 由 AppPaths 创建 `config/webview`，通过 builder 显式设置绝对路径，失败显示原生错误并停止。I356 已核对正式 release 的实际缓存、重启复用、正常退出与干净便携产物；I358 Linux 复用固定目录并用 GTK 提示启动错误，已编码但平台编译/运行未验证；macOS 方案、企业策略、安装器与签名仍未核实 | 拒绝 Windows 缓存环境覆盖和固定目录重解析点；Linux 拒绝非 UTF-8 根及固定目录符号链接，无图形会话在打开数据库前停止。不回退到系统路径。macOS 固定缓存方案继续待决，不以 Windows 检查或 Linux 依赖树解析通过三平台/云盘整体验收 |
| D02 | 内置预设种子版本从 `0` 开始；I359 保存基线及永久用户字段；I360 DeepSeek 按官方目录递增至 1，仅更新系统模型字段，其余目录仍为 0。完整种子 0 基线仅用于旧摘要只读重放；预览摘要/修订/收据与来源同事务核验 | 没有历史来源则不猜测归属或补写来源；同版本内容漂移、降级、并发变化和不兼容元数据稳定拒绝。公开模型目录不赋予连接核验或路由资格，真实账号/协议/原生投影及其他预设目录继续按门禁核实 |
| D03 | 所有工具通过第 22.7 节 TOML 契约加载 | 版本、路径或字段未核实时只读发现，写入返回 `unsupported_version` |
| D04 | 四种协议使用第 22.11 节统一模型和超时 | 未声明字段、事件或降级规则返回 `unsupported_format`，不静默丢弃 |
| D05 | 额度和余额是可选能力，默认状态为 `unknown`，不计入成功连接判定 | 没有数据源或认证证据时不请求、不显示零值 |
| D06 | 使用 `ADSN/1` 快照；设备路径和凭据引用导入后必须显式重关联 | 路径或资源无法重关联时只预览并保留本地对象 |
| D07 | 使用第 22.9 节加密信封、密钥链和恢复口令协议 | 任一密钥或解密步骤失败即停止覆盖，禁止明文回退 |
| D08 | 使用工具契约声明的 `route_path_strategy`、`route_base_url_template`、协议后缀和回环限制；`/agent-dock/<tool_id>/<protocol>` 只作为默认逻辑归属示例 | 路径、工具 ID、原生追加路径或 token 不明确时返回 `route_not_found`／`route_unauthorized`；无法唯一归属时使用专用端口或保持只读 |
| D09 | 使用第 22.8 节实例锁、目标锁、拒绝链接和哈希冲突关闭 | 共享卷或平台能力无法验证时禁止写入 |
| D10 | 使用 3 次尝试、100/500/2000 ms 退避、30 秒 Retry-After 上限和结果未知不重试 | 不满足安全重试条件时直接返回稳定错误 |
| D11 | 恢复直连失败阻止正常退出；30 秒后只允许用户明确强制退出 | 强制退出保留 pending 并显示可能仍指向本机路由 |
| D12 | 使用 `preview_only`、逐对象选择、同哈希跳过、冲突不自动合并 | 版本或清单不兼容时不导入、不删除、不覆盖 |
| D13 | 仅允许固定可执行文件和参数数组，30 秒超时、1 MiB 输出上限 | 来源、版本或权限未核实时只检测，不安装或升级 |
| D14 | 当前基线只删除 SQLite 会话/消息索引；源文件范围额外重置索引游标，操作结果与删除同事务提交 | 原始日志和 `config/sessions/` 缓存不删除，重扫可重建索引；`request_logs` 与去重映射保留。原始文件/缓存删除、统计删除及部分失败策略待决 |
| D15 | 性能测试固定记录冷/热状态、P50/P95、样本数、硬件和版本；费用/速度/缓存缺失显示未知 | 未定义统计口径时不输出伪造百分比或零值 |
| D16 | Provider `auth_type` 固定为 `api_key`、`oauth`、`custom_header`、`none`；凭据引用固定为 `api_key`、`oauth_access_token`、`oauth_refresh_token`、`custom_header`；更新采用新引用前滚，`route_eligibility` 与 `verification_state` 独立保存 | 资格未知禁止路由和聚合，OAuth 结果未知要求重新认证 |
| D17 | 日志队列 1024，批量 100 条或 250 ms，满队列背压 5 秒后标记缺口 | 不静默丢弃；统计页面显示采集不完整 |

当外部证据与默认值冲突时，必须新增契约或决议记录、迁移（如需）、固定夹具和验收条目；不能直接修改旧契约让历史配置在无迁移的情况下改变语义。

### 22.16 日志和脱敏字段合同

结构化日志事件只允许字段：`event`、`level`、`operation_id`、`tool_id`、`provider_id`、`phase`、`error_code`、`duration_ms`、`attempt_count`、`status`、`queue_depth`、`path_kind`。禁止记录任意 `details`、URL 查询串、Header、请求／响应正文、配置原文、绝对用户目录和密钥链账户值。

脱敏顺序固定为：先丢弃禁止字段 → 对 URL 删除 query/fragment → 对 Header 仅保留名称并将 `authorization`、`cookie`、`x-api-key`、`proxy-authorization` 值替换为 `<redacted>` → 对错误文本截断 512 字符并删除疑似 Token 的长十六进制、JWT 和 `sk-` 前缀片段 → 仅保留稳定错误码。脱敏失败时整条日志丢弃并增加内部计数，不输出原文。

日志由 `tracing` 统一输出到 `logs/agent-dock.log`，使用 `tracing-appender` 按天滚动，单文件上限 32 MiB，保留最近 14 天；写入权限按用户私有目录设置。滚动、磁盘满和队列背压只更新受控计数与 `operations`／运行时状态，不改变脱敏白名单，也不把原始事件写入备用日志。启动时清理超期日志前校验路径属于 `logs/` 且为普通文件。

I140 交付记录（2026-10-19，前端导航层与路由状态）：侧栏由全部内部路由改为四个一级分组（工作区、资源、运行、系统），导入、同步、编辑和恢复页面继续由业务页按钮与深链接进入。新增 `sidebarPageKey` 将 Provider 检查/直连、MCP/Prompt/Skill 同步与导入、路由恢复、同步子页面归属到对应一级入口；当前子路由仍显示父级选中态，并保留项目待处理计数、键盘焦点和移动端横向滚动。导航项继续使用第三方 shadcn/ui `Button asChild` 与 React Router `NavLink`，没有改变业务 API、数据或未保存修改保护。

I141 交付记录（2026-10-19，Hermes 记忆写入闭环）：固定采用官方 Hermes Agent v0.22.2 的 `HERMES_HOME/memories/MEMORY.md` 与 `USER.md` 整文件格式；只有当前 PATH 中唯一可解析的 `hermes`（Windows 为 `hermes.exe`）输出精确版本 token `0.22.2` 时开放写入，其他版本、多个候选或缺少 CLI 保持只读。`HermesMemoryPage` 使用第三方 shadcn/ui `Card`、`Textarea`、`Button`，写入携带 UUID v4、读取时正文哈希和显式确认；Application Service 在备份锁后取得目标锁，登记 `tool_config_publish` pending，首写/操作回滚恢复点使用加密备份，发布阶段采用临时文件、fsync 与原子发布，文件发布或数据库提交失败保留 recovery 状态。外部哈希变化、符号链接、非 UTF-8、控制字符和 2 MiB 上限均拒绝；正文不写入日志或操作详情。固定版本证据来自 Hermes v0.22.2 官方 memory 文档及 CLI `--version` 实现。Rust Hermes 定向测试 10 通过、1 忽略，前端构建和差异检查通过；真实 Hermes CLI、Tauri IPC、系统密钥链、跨平台和数据库失败注入仍未验证，S13/T14 整项不提升。见[Hermes 记忆写入](验证/2026-10-19-Hermes记忆写入.txt)。

I142 交付记录（2026-10-19，Skills GitHub 搜索分页）：GitHub 远程 Skill 搜索前端接入后端已有的 1～10 页查询边界，首次搜索固定第 1 页，后续通过第三方 shadcn/ui `Button` 加载下一页；候选按 GitHub repository ID 去重，显示已加载数量与服务端总数，达到第 10 页后不再发出无效请求。搜索请求使用独立代次，旧关键词或清除操作返回后不会覆盖当前结果，也不会提前清除忙碌状态。API 保持固定 `api.github.com`、20 条每页和既有只读候选安装流程，未把搜索结果声明为已核实 Skill。`npm run build` 与 `git diff --check` 通过；真实 GitHub 限流、Tauri IPC、网络中断和桌面无障碍端到端仍未验证，M10/M11 整项状态不提升。见[Skills GitHub 搜索分页](验证/2026-10-19-SkillsGitHub搜索分页.txt)。

I143 交付记录（2026-10-19，Skills 来源搜索扩展）：新增 `skills.sh` 只读搜索源，使用其公开 `/api/search` JSON 接口读取来源、Skill 名称和安装次数，响应大小、超时、状态码、限流和字段路径均受边界校验。`SkillSearchSource` 增加 `skills_sh`，该来源只允许第 1 页；候选的 `id` 必须与 `source/skillId` 精确一致，来源和 Skill 标识拒绝 URL 分隔符与越界路径。前端使用第三方 shadcn/ui `Select` 选择 GitHub 或 skills.sh，skills.sh 候选显示“仅搜索结果”，不进入 GitHub 安装页。GitHub 的 tree/blob 安装链路保持不变；下载源和版本未核实的 skills.sh 结果不会写入本地 Skill。skills.sh 候选规范化和异常来源测试 5 项通过，`npm run build`、`git diff --check` 通过；真实 skills.sh 限流、网络变化、Tauri IPC、跨平台和实际下载源仍未验证，M9/M10 整项不提升。见[Skills 来源搜索扩展](验证/2026-10-19-Skills来源搜索扩展.txt)。

I144 交付记录（2026-10-19，Skills 远程搜索状态可见性）：远程 GitHub/skills.sh 搜索失败状态增加 Skills 页面内的 shadcn/ui `Card` 错误状态，搜索来源、不可达、限流和其他失败信息在执行其他刷新后仍保留；成功搜索和清除/切换来源会清理旧错误，旧请求不会写入新状态。无结果继续显示明确空结果，skills.sh 候选继续保持只读。`npm run build` 与 `git diff --check` 通过；真实网络错误分类、Tauri IPC、屏幕阅读器和跨平台行为仍未验证，M9 整项不提升。见[Skills 远程搜索状态卡](验证/2026-10-19-Skills远程搜索状态卡.txt)。

I145 交付记录（2026-10-19，Skills 状态反馈 shadcn/ui Alert）：新增第三方 shadcn/ui `Alert`、`AlertTitle`、`AlertDescription` 组件，并将 Skills 页面本地扫描问题和远程搜索失败状态迁移到 Alert；保留原有错误文本、数量截断、来源切换、清除和请求代次保护。扫描问题使用琥珀色语义提示，远程搜索使用 destructive 变体，标题与描述分层并适配暗色主题。`npm run build` 与 `git diff --check` 通过，Vite 保留既有主 chunk 超过 500 kB 提示；真实 Tauri IPC、桌面 WebView、屏幕阅读器、键盘/触控端到端及跨平台主题渲染仍未验证，不提升 M9/M10/M11 整项。见[Skills 状态 Alert](验证/2026-10-19-Skills状态Alert.txt)。

I146 交付记录（2026-10-19，用量百分比趋势缩放）：修复 `UsageVisualization` 失败率和缓存命中率柱形最大值按 0～1 计算、柱高按百分比计算造成的比例溢出。新增展示值计算，百分比指标统一先转换为 0～100 后再参与最大值和柱高计算；其他指标单位及未知值空心标记保持不变。`npm run build` 与 `git diff --check` 通过，Vite 保留既有主 chunk 超过 500 kB 提示；真实 Tauri IPC、桌面 WebView、长期真实用量数据、屏幕阅读器和跨平台渲染仍未验证。见[用量百分比趋势缩放](验证/2026-10-19-用量百分比趋势缩放.txt)。

I147 交付记录（2026-10-19，路由状态文案一致性）：路由页根据 `RuntimeStatusView.activeTools` 显示实际已启用工具；启动提示同步显示活动工具，不再笼统宣称“仅提供健康端点”。页面明确区分已核实且启用的转发路径与返回 `unsupported_version`／`route_unauthorized` 的其他路径。`npm run build` 与 `git diff --check` 通过，Vite 保留既有主 chunk 超过 500 kB 提示；真实工具接管、Provider 账号、Tauri WebView、跨平台和生产上游请求仍未验证，不提升路由整项验收状态。见[路由状态文案一致性](验证/2026-10-19-路由状态文案一致性.txt)。

I148 交付记录（2026-10-19，Skills 批量更新进度组件）：Skills 批量更新运行态改用第三方 shadcn/ui `Progress`、`Card` 和 `Badge`，按处理、发布、取消阶段提供文字与非颜色状态，进度值限制在有效范围并保留无障碍状态语义。复用既有 `skill_update`、操作状态轮询、取消和恢复流程，未扩大后端兼容范围。`npm run build`、`git diff --check` 通过；真实 Tauri、桌面 WebView、GitHub 网络、屏幕阅读器和跨平台主题仍未验证，M9/M10/M11 整项状态不变。见[Skills 批量更新进度组件](验证/2026-10-19-Skills批量更新进度组件.txt)。

I149 交付记录（2026-10-19，长耗时流程 Progress 组件统一）：便携导出、完整快照预览/导入、云端上传/读取、Provider 协议检查和 Provider 直连切换页面统一使用第三方 shadcn/ui `Progress`，按各自真实阶段总数转换 0～100，未知进度保持未确定状态并保留中文 `aria-label`。未改变后端操作、取消、恢复和原子提交边界。`npm run build`、`git diff --check` 通过，离线 Rust 库回归 1099 通过、34 忽略、0 失败；原生 `<progress>` 标签已清零。真实桌面、网络远端、屏幕阅读器和跨平台仍未验证。见[长耗时流程 Progress 组件统一](验证/2026-10-19-长耗时流程Progress组件.txt)。

I150 交付记录（2026-10-19，Progress 未确定状态）：通用 shadcn/ui `Progress` 在 `value` 缺失时显示静态未确定指示段，并在组件边界将数值限制为 0～100；不引入无限动画，保留长耗时页面的 `aria-label`、后端阶段和取消语义。`npm run build`、`git diff --check` 通过；真实桌面 WebView、屏幕阅读器和跨平台仍未验证。见[Progress 未确定状态可见性](验证/2026-10-19-Progress未确定状态.txt)。

I151 交付记录（2026-10-19，设置页快照与备份进度）：设置页的配置快照导入和待处理备份操作接入第三方 shadcn/ui `Progress`。进度条只使用服务端 `progressCurrent/progressTotal` 计算，缺少有效总数时保持未确定状态；阶段文本、操作 ID、错误码、取消和恢复按钮继续使用原状态契约。该改动只改善状态可见性，不改变快照/备份操作或原子提交边界。`npm run build`、`git diff --check` 通过；真实 Tauri、桌面 WebView、屏幕阅读器和跨平台渲染仍未验证。见[设置页快照与备份进度](验证/2026-10-19-设置页快照与备份进度.txt)。

I152 交付记录（2026-10-19，用量筛选错误提示）：用量页日期筛选校验错误改用第三方 shadcn/ui `Alert`、`AlertTitle` 和 `AlertDescription`，保留原错误文本、`aria-invalid` 与 `aria-describedby` 关联；不改变筛选请求、统计口径或未知值处理。`npm run build`、`git diff --check` 通过；真实桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[用量筛选错误提示](验证/2026-10-19-用量筛选错误提示.txt)。

I153 交付记录（2026-10-19，会话查看器失败状态）：会话读取失败和 Markdown 导出进度查询失败统一使用第三方 shadcn/ui `Alert` 分层呈现，保留原操作 ID、重试、状态核对和不重复下载边界；不改变会话索引、导出或删除逻辑。`npm run build`、`git diff --check` 通过；真实桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[会话查看器失败状态](验证/2026-10-19-会话查看器失败状态.txt)。

I154 交付记录（2026-10-19，MCP 同步状态反馈）：MCP 工具单条/批量同步页使用第三方 shadcn/ui `Progress` 展示服务端阶段，未知总数保持未确定状态；普通提示与状态核对失败使用 `Alert`，保留原操作 ID、回滚、取消边界和归属校验。`npm run build`、`git diff --check` 通过；真实 Tauri、桌面 WebView、工具原生加载、屏幕阅读器和跨平台主题仍未验证。见[MCP同步状态反馈](验证/2026-10-19-MCP同步状态反馈.txt)。

I155 交付记录（2026-10-19，Prompt 同步状态反馈）：Prompt 工具同步页使用第三方 shadcn/ui `Progress` 展示服务端阶段，未知总数保持未确定状态；连接、目标校验、普通提示和状态核对失败使用 `Alert`，保留原操作 ID、文件恢复和原子提交不可中断语义。`npm run build`、`git diff --check` 通过；真实 Tauri、桌面 WebView、工具原生读取、屏幕阅读器和跨平台主题仍未验证。见[Prompt同步状态反馈](验证/2026-10-19-Prompt同步状态反馈.txt)。

I156 交付记录（2026-10-19，工具配置状态反馈）：工具配置页的待恢复发布、原生投影待处理和重启提示使用第三方 shadcn/ui `Alert`，待恢复操作增加基于服务端阶段的 `Progress`；保留只读原因、恢复按钮和原有写入门禁。`npm run build`、`git diff --check` 通过；真实 Tauri、桌面 WebView、工具进程重启、屏幕阅读器和跨平台主题仍未验证。见[工具配置状态反馈](验证/2026-10-19-工具配置状态反馈.txt)。

I157 交付记录（2026-10-19，Skills 批量更新状态反馈）：Skills 批量检查/更新页的结果提示使用第三方 shadcn/ui `Alert` 与 `AlertTitle`/`AlertDescription`，进度查询失败使用 destructive Alert；保留真实操作 ID、阶段 `Progress`、取消、恢复和逐项结果表格。`npm run build`、`git diff --check` 通过；真实 Tauri、GitHub 网络、桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[Skills 批量更新 Alert](验证/2026-10-19-Skills批量更新Alert.txt)。

I158 交付记录（2026-10-19，Provider 协议检查状态反馈）：Provider 协议检查页的启动/读取失败和操作状态暂不可读提示使用第三方 shadcn/ui `Alert` 分层呈现；保留原操作 ID、取消、重试和请求幂等语义。`npm run build`、`git diff --check` 通过；真实 Tauri、上游 Provider、桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[Provider协议检查Alert](验证/2026-10-19-Provider协议检查Alert.txt)。

I159 交付记录（2026-10-19，CLI 管理状态反馈）：CLI 版本审查、任务列表、后台状态查询和候选核实反馈使用第三方 shadcn/ui `Alert` 分层呈现；保留操作 ID、轮询、取消、恢复、候选核对和错误码，不改变 CLI 安装/升级 API。`npm run build`、`git diff --check` 通过；真实 Tauri、官方网络、Windows 原生进程、桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[CLI状态Alert](验证/2026-10-19-CLI状态Alert.txt)。

I160 交付记录（2026-10-19，全局工作区状态反馈）：工作区全局提示、路由采集缺口、恢复意图、运行状态错误和项目待投影提示使用第三方 shadcn/ui `Alert` 分层呈现；保留关闭提示、项目页跳转、数据库恢复入口和原有状态契约。`npm run build`、`git diff --check`、`cargo test --offline --lib --quiet`（1099 通过、34 忽略、0 失败）通过；真实 Tauri、路由进程退出恢复、桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[全局状态Alert](验证/2026-10-19-全局状态Alert.txt)。

I161 交付记录（2026-10-19，路由状态反馈）：Provider 健康/请求日志的筛选与读取失败、路由令牌状态与操作失败使用第三方 shadcn/ui `Alert` 分层呈现；保留日志查询代次、熔断重置、令牌恢复、操作 ID 和密钥链边界。`npm run build`、`git diff --check` 通过；真实 Tauri、回环路由进程、系统密钥链、桌面 WebView、屏幕阅读器和跨平台主题仍未验证。见[路由状态Alert](验证/2026-10-19-路由状态Alert.txt)。

I162 交付记录（2026-10-19，S3 归档条件删除传输子范围）：S3 传输层新增仅面向快照归档对象的 `DeleteObject` 请求。对象键必须由已核验的 snapshot UUID 与大小生成，必须携带强 ETag `If-Match`，禁止索引对象、无条件删除、正文和 SDK 隐式重试；请求范围校验固定端点、桶、前缀、路径风格和 `x-id=DeleteObject`，412 明确返回冲突，超时/未知结果保留远端可能变化状态。现阶段仅提供内部传输能力，未接入远端残留清理命令、数据库收据或前端入口，不得据此宣称远端残留清理完成。S3 隔离 HTTP 夹具新增成功、412 冲突、索引拒绝与请求范围断言；定向测试 1 项通过，既有库测试回归仍通过。真实 S3、账号/TLS、Tauri IPC、系统密钥链和跨平台未验证。见[S3 归档条件删除传输](验证/2026-10-19-S3归档条件删除传输.txt)。

I163 交付记录（2026-10-19，远端归档清理闭环）：在既有强 ETag 条件删除传输基础上，新增 `RemoteArchiveCleanupRequest` 校验、远端清理 operation cursor/recovery 状态机、WebDAV/S3 统一删除抽象及 Tauri 命令 `sync_archive_remote_cleanup`、`_resume`、`_status`、`_pending`。归档列表返回 `archiveEtag` 与 `canRemoteCleanup`，仅对已终态、未写入索引、来源父级已终态、版本/哈希/强 ETag一致且无待恢复记录的孤立快照开放；索引对象、已完成发布和未知结果均拒绝或进入 recovery。前端 `/sync/archives` 使用第三方 shadcn/ui Card、Badge、Button、Dialog 展示远端清理入口、强 ETag、状态、取消和恢复；本地归档清理与远端清理状态分开显示，不显示凭据。

I241 交付记录（2026-10-26，会话复制剪贴板降级）：会话详情的完整会话、完整轮次和单事件复制先由后端生成已核实 artifact，再尝试系统剪贴板；剪贴板能力缺失或写入失败时保留 artifact，并使用第三方 shadcn/ui `Card`、`Textarea`、`Button` 展示可选择文本。切换会话会清除旧降级内容，正常复制成功会清除旧降级面板；不改变会话索引范围、凭据脱敏或复制接口契约。`npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；真实 Tauri/WebView 剪贴板权限、桌面读屏和跨平台仍未验证。见[会话复制剪贴板降级](验证/2026-10-26-会话复制剪贴板降级.txt)。

I242 交付记录（2026-10-26，用量明细分页恢复）：用量页明细追加读取失败时在明细区域使用第三方 shadcn/ui destructive `Alert` 保留脱敏错误、当前列表和原游标，并提供同一 `onLoadMore` 入口重试；成功筛选或分页读取清除该错误。追加结果按 `attemptId` 去重，避免游标重放或服务端重叠造成重复尝试记录；不改变统计查询、费用口径或请求详情路由。`npx tsc --noEmit`、`npm run build` 通过；真实 Tauri/WebView、SQLite 并发变更、桌面读屏和跨平台仍未验证。见[用量明细分页恢复](验证/2026-10-26-用量明细分页恢复.txt)。

I243 交付记录（2026-10-26，用量筛选错误保留）：用量筛选的 summary/trend/detail 联合读取失败时，在用量页使用第三方 shadcn/ui destructive `Alert` 显示脱敏错误，并保留上一次成功结果与已应用条件；下一次成功筛选或工作区刷新成功后清除错误。分页错误仍使用 I242 的独立提示和原游标重试，不改变查询口径或后端接口。`npx tsc --noEmit`、`npm run build` 通过；真实 Tauri/WebView、SQLite、桌面读屏和跨平台仍未验证。见[用量筛选错误保留](验证/2026-10-26-用量筛选错误保留.txt)。

I244 交付记录（2026-10-26，Provider 列表读取恢复）：Provider 搜索和分页读取失败时在列表区域使用第三方 shadcn/ui destructive `Alert` 保留原列表、筛选条件和分页游标，并提供同一搜索/分页入口重试；成功读取或工作区刷新后清除错误。分页追加按 Provider ID 去重，避免游标重放造成重复行；不改变 Provider CAS、排序和凭据接口。`npx tsc --noEmit`、`npm run build` 通过；真实 Tauri/WebView、SQLite 并发变化、桌面读屏和跨平台仍未验证。见[Provider 列表读取恢复](验证/2026-10-26-Provider列表读取恢复.txt)。

I245 交付记录（2026-10-26，MCP 列表读取恢复）：MCP 搜索和分页读取失败时在资源列表区域使用第三方 shadcn/ui destructive `Alert` 保留原列表、筛选条件和分页游标，并提供同一搜索/分页入口重试；成功读取或工作区刷新后清除错误。分页追加按 MCP ID 去重，避免游标重放造成重复卡片；不改变 MCP 配置、凭据或同步接口。`npx tsc --noEmit`、`npm run build` 通过；真实 Tauri/WebView、SQLite 并发变化、桌面读屏和跨平台仍未验证。见[MCP 列表读取恢复](验证/2026-10-26-MCP列表读取恢复.txt)。

验证：`cargo check --offline` 通过；`cargo test --offline --lib remote_cleanup_request --quiet` 通过 3 项；`cargo test --offline --lib s3_http --quiet` 既有定向回归已通过；`npm run build` 通过；`git diff --check` 通过。完整 `cargo test --offline --lib --quiet` 本轮为 1099 通过、34 忽略、1 个既有 `provider_network_pinned_host_ignores_proxy_environment_and_does_not_follow_redirects` 失败（Windows 非阻塞 socket WouldBlock，非本增量代码）。真实 WebDAV/S3、Tauri IPC、系统密钥链、桌面 WebView、进程崩溃和跨平台仍未验证；远端清理整项需求不因本地夹具通过而提升为全面完成。

I246（2026-10-26）：Prompt 列表读取恢复。Prompt 搜索/分页失败保留旧列表和游标，按失败类型提供重试；搜索失败不按新关键词本地过滤旧列表，成功刷新和导入清除错误，分页追加按 Prompt ID 忽略大小写去重。实现位置：`src/components/prompts-page.tsx`、`src/components/agent-dock-workspace.tsx`。前端验证通过，真实桌面、原生工具和跨平台联合验证仍待完成。见[Prompt列表读取恢复](验证/2026-10-26-Prompt列表读取恢复.txt)。

I247（2026-10-26）：Skills 列表读取恢复。Skills 搜索/分页失败保留旧列表和游标，按失败类型提供重试；搜索失败不按新关键词本地过滤旧列表，成功刷新、扫描和变更后刷新清除错误，分页追加按 Skill ID 忽略大小写去重。实现位置：`src/components/skills-page.tsx`、`src/components/agent-dock-workspace.tsx`。前端验证通过，真实桌面、外部源、原生工具和跨平台联合验证仍待完成。见[Skills列表读取恢复](验证/2026-10-26-Skills列表读取恢复.txt)。

I248（2026-10-26）：项目列表读取恢复。项目搜索/分页失败保留旧列表和游标，按失败类型提供重试；搜索失败不按新关键词本地过滤旧列表，成功刷新和导入清除错误，分页追加按项目 ID 忽略大小写去重。实现位置：`src/components/projects-page.tsx`、`src/components/agent-dock-workspace.tsx`。前端验证通过，真实桌面、项目应用、原生工具和跨平台联合验证仍待完成。见[项目列表读取恢复](验证/2026-10-26-项目列表读取恢复.txt)。



I249（2026-10-26）：Rust 全量库回归。执行 `cargo test --offline --lib --quiet`，1254 通过、0 失败、39 忽略；验证现有后端模块回归，不改变外部兼容门禁或稳定需求状态。保留既有 `write_memory` dead_code 警告和真实桌面/外部环境未验证边界。见[验证记录](验证/2026-10-26-Rust全量库回归.txt)。

I250（2026-10-26）：Skills 远程搜索失败重试。远程 GitHub/skills.sh 查询失败保留旧候选并按失败页码重试，使用 shadcn/ui Alert/Button 展示状态；请求代次、来源切换和清除边界保持。实现位置：`src/components/skills-page.tsx`、`src/components/agent-dock-workspace.tsx`。前端验证通过，真实网络和跨平台联合验证仍待完成。见[Skills远程搜索失败重试](验证/2026-10-26-Skills远程搜索失败重试.txt)。

I251 交付记录（2026-10-26，工具发现读取恢复）：工具发现请求单独捕获失败，不再因发现接口失败使整次工作区刷新失败；工具页使用第三方 shadcn/ui destructive `Alert` 保留上一次成功发现结果并提供重试入口。成功发现后重新读取工具绑定；绑定部分失败会显示脱敏错误，成功读取的绑定更新，失败项保留已有绑定（如有），重试仍使用同一刷新入口；不改变工具版本契约、原生写入门禁和内部模式状态。
- 验证：`npx tsc --noEmit`、`npm run build` 通过；构建保留既有 Vite 主 chunk 超过 500 kB 提示。`git diff --check` 通过。
- 已完成但未验证：真实 Tauri/WebView IPC、工具发现进程和文件环境、桌面读屏及 macOS/Linux 联合验证；本轮未新增 Rust 测试。
- 未完成：S1/T6/R3 等工具发现、原生投影和跨平台完整验收仍未完成；本增量不提升关联需求整项状态。见[工具发现读取恢复](验证/2026-10-26-工具发现读取恢复.txt)。

I252 交付记录（2026-10-26，CLI 任务列表读取恢复）：CLI 受管任务列表刷新或切换待处理筛选时保留上一次成功页，不在请求开始时清空；加载状态明确标记旧结果仍在使用，读取失败显示 destructive Alert 并区分是否有可用旧结果。成功读取后替换为新条件结果；不改变任务操作 ID、分页游标、审查和安装契约。
- 验证：`npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；构建保留既有 Vite 主 chunk 超过 500 kB 提示。
- 已完成但未验证：真实 Tauri/WebView IPC、CLI 任务数据库并发变化、外部 CLI/网络、桌面读屏及 macOS/Linux 联合验证；本轮未新增 Rust 测试。
- 未完成：T6/T7/T8 CLI 全工具、平台和真实安装生命周期验收仍未完成；本增量不提升关联需求整项状态。见[CLI任务列表读取恢复](验证/2026-10-26-CLI任务列表读取恢复.txt)。

I253 交付记录（2026-10-26，CLI 发现读取恢复）：全局刷新将 `cli_list` 读取作为独立结果处理；CLI 列表失败不再使 Provider、资源、会话和用量刷新整体失败。CLI 页面使用第三方 shadcn/ui destructive `Alert` 保留上一次成功发现结果并提供重试，成功读取后清除错误；不改变版本检查、操作 ID、安装和未核实渠道门禁。
- 验证：`npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；构建保留既有 Vite 主 chunk 超过 500 kB 提示。
- 已完成但未验证：真实 Tauri/WebView IPC、CLI 发现进程与 PATH 环境、外部网络、桌面读屏及 macOS/Linux 联合验证；本轮未新增 Rust 测试。
- 未完成：T6/T7/T8 全工具、平台和真实安装生命周期验收仍未完成；本增量不提升关联需求整项状态。见[CLI发现读取恢复](验证/2026-10-26-CLI发现读取恢复.txt)。

I254 交付记录（2026-10-26，路由配置读取恢复）：全局刷新和路由工具切换将 `routing_get_config` 作为独立结果处理；读取失败不再使其他工作区数据整体失败，路由配置保留上一次成功值并在工作区使用第三方 shadcn/ui destructive `Alert` 提供重试。切换工具成功后清除错误，未改变路由协议、队列、接管和原生投影门禁。

I255 交付记录（2026-10-26，设置与运行状态读取恢复）：全局刷新将 `settings_get` 与 `runtime_status` 作为独立结果处理；任一读取失败不再使其他工作区数据整体失败。设置读取失败时保留上一次成功设置（若有），设置页在无旧值时保持不可用卡片；运行状态读取失败时保留上一次成功状态（若有），工作区分别使用第三方 shadcn/ui destructive `Alert` 展示脱敏错误并提供重试入口。成功读取后清除对应错误，不改变设置 CAS、路由生命周期或运行状态契约。前端类型、构建和差异检查通过；真实 Tauri/WebView IPC、SQLite 并发设置变化、回环服务生命周期、桌面读屏及 macOS/Linux 联合验证仍待完成。见[设置与运行状态读取恢复](验证/2026-10-26-设置与运行状态读取恢复.txt)。
- 验证：`npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；构建保留既有 Vite 主 chunk 超过 500 kB 提示。
- 已完成但未验证：真实 Tauri/WebView IPC、SQLite 并发配置变化、回环服务生命周期、桌面读屏及 macOS/Linux 联合验证；本轮未新增 Rust 测试。
- 未完成：R1/R3/R4/R9/R10 路由完整真实环境验收仍未完成；本增量不提升关联需求整项状态。见[路由配置读取恢复](验证/2026-10-26-路由配置读取恢复.txt)。
I256 交付记录（2026-10-26，备份数据读取恢复）：全局刷新将备份列表、待处理备份操作和备份容量扫描作为独立结果处理；任一读取失败不再使其他工作区数据整体失败。成功读取的部分更新对应状态，失败部分保留上一次成功结果，并在工作区使用第三方 shadcn/ui destructive Alert 汇总脱敏错误和重试入口；不改变备份加密、清理、恢复和容量预检契约。前端类型、构建和差异检查通过；真实 Tauri/WebView IPC、备份目录并发变化、系统密钥链、桌面读屏及 macOS/Linux 联合验证仍待完成。见[备份数据读取恢复](验证/2026-10-26-备份数据读取恢复.txt)。
I257 交付记录（2026-10-26，资源列表读取恢复）：全局刷新将 MCP、Prompt、Skills 和项目首屏列表读取作为独立结果处理；任一列表接口失败不再使其他工作区数据整体失败，保留对应上一次成功列表、分页游标和筛选条件，并沿用各页面已有第三方 shadcn/ui Alert 重试入口。成功读取后清除对应错误；不改变资源编辑、绑定、导入导出和项目应用契约。前端类型检查通过；真实 Tauri/WebView IPC、SQLite 并发变化、桌面读屏及 macOS/Linux 联合验证仍待完成。见[资源列表读取恢复](验证/2026-10-26-资源列表读取恢复.txt)。
I258 交付记录（2026-10-26，用量刷新读取恢复）：全局刷新将用量汇总、趋势和明细作为独立结果处理；部分统计失败时保留其他成功统计和上一次失败部分的旧值，分别使用既有用量错误提示展示脱敏错误，明细失败保留原列表和游标。成功读取后清除对应错误；不改变筛选口径、请求详情和分页契约。前端类型检查通过；真实 Tauri/WebView IPC、SQLite 并发日志变化、桌面读屏及 macOS/Linux 联合验证仍待完成。见[用量刷新读取恢复](验证/2026-10-26-用量刷新读取恢复.txt)。
I259 交付记录（2026-10-26，Provider 首屏读取恢复）：全局刷新将 Provider 首屏列表读取作为独立结果处理；Provider 读取失败时保留旧列表、排序和分页状态，Provider 页面沿用现有 destructive Alert 与重试入口，额度刷新不会因缺少新列表而伪造或清空，其他工作区数据继续提交。成功读取后清除错误；不改变 Provider CAS、凭据、排序和额度接口契约。前端类型、构建和差异检查通过；真实 Tauri/WebView IPC、SQLite 并发变化、系统密钥链、桌面读屏及 macOS/Linux 联合验证仍待完成。见[Provider 首屏读取恢复](验证/2026-10-26-Provider首屏读取恢复.txt)。
I260 交付记录（2026-10-26，待处理操作读取恢复）：全局刷新将待处理项目应用和工具配置操作列表作为独立结果处理；读取失败时保留旧列表，不再用空列表覆盖待恢复任务，并在工作区使用第三方 shadcn/ui destructive Alert 汇总错误和提供重试。成功读取后清除错误；不改变操作收据、回滚、恢复和取消边界。前端类型、构建和差异检查通过；真实 Tauri/WebView IPC、SQLite 并发变化、桌面读屏及 macOS/Linux 联合验证仍待完成。见[待处理操作读取恢复](验证/2026-10-26-待处理操作读取恢复.txt)。
I261 年度热力图完整趋势边界（2026-10-26，U5，实施责任：Agent Dock开发）：`usage_trend` 的 `UsageQuery.limit` 继续执行统一 1～200 输入校验，但趋势结果是按 UTC 日期聚合的完整集合，不将该字段解释为日期点分页上限；否则闰年热力图会被截断。Repository 的 rollup 查询保留全部匹配日期，前端按已返回日期构造 365/366 天网格；新增 Rust 夹具写入 2024 年 366 个日期并以 `limit=1` 验证首尾日期和逐日计数均完整。该边界不改变汇总/明细分页契约，也不填充无数据日期为虚构记录。`cargo test --offline --lib usage_trend_returns_complete_leap_year_for_heatmap_even_with_list_limit` 通过；真实 Tauri、SQLite 并发归档、桌面热力图读屏及跨平台渲染仍未验证，U5 整项状态不提升。见[年度热力图完整趋势](验证/2026-10-26-年度热力图完整趋势.txt)。
I262 Provider 直连首屏读取隔离（2026-10-26，P3/P4/P5/T6，实施责任：Agent Dock开发）：直连页面将 Provider 列表、工具发现和待恢复操作读取分别捕获；部分失败时保留成功读取的数据并显示脱敏错误，`isLoaded` 保持关闭以禁止生成差异和发布，避免把旧数据当作已核实的当前配置。全部读取成功后才开放直连预览，并继续复用原有版本、哈希、凭据和操作收据校验。前端 `npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；Vite 主 chunk 超过 500 kB 的既有警告保持。真实 Tauri/WebView IPC、工具文件并发变化、桌面读屏及跨平台仍未验证，关联需求整项状态不提升。见[Provider直连首屏读取隔离](验证/2026-10-26-Provider直连首屏读取隔离.txt)。
I263 Provider 直连深链接参数同步（2026-10-26，P3/P4/M16，实施责任：Agent Dock开发）：直连页监听 `/providers/switch` 的 `providerId`/`toolId` 查询变化，浏览器前进后退或同页深链接切换时重置目标草稿并按新的 Provider 身份重新读取；手动选择工具不会被旧查询参数覆盖。直连读取仍以实际服务端列表、工具发现、待恢复操作和配置哈希为准，未开放任何额外写入。前端 `npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；真实 Router/Tauri 关闭守卫、桌面 IPC、工具文件并发及跨平台仍未验证。见[Provider直连深链接参数同步](验证/2026-10-26-Provider直连深链接参数同步.txt)。
I264 Provider 额度读取失败隔离（2026-10-26，U7/U8/P5，实施责任：Agent Dock开发）：Provider 额度页将 Provider 详情、额度缓存和最近额度任务分开读取；额度或任务读取失败时保留归属已核实的 Provider，额度显示为未知并继续使用 Alert 脱敏提示，不把读取失败误报为“没有余额数据源”，也不开放刷新。每个返回继续核对 Provider ID、连接 revision、操作 ID 和任务 owner；全部读取成功后才显示对应额度操作。前端 `npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；真实额度 API、系统密钥链、Tauri/WebView 和跨平台仍未验证，U7/U8 整项状态不提升。见[Provider额度读取失败隔离](验证/2026-10-26-Provider额度读取失败隔离.txt)。
I265 MCP 工具同步首屏读取隔离（2026-10-26，M1/M5/P6/T6，实施责任：Agent Dock开发）：MCP 单条详情、待恢复操作和批量 MCP 列表使用独立结果捕获；单条路由的 MCP ID 必须通过 UUID 校验，批量路由必须成功读取列表。成功部分继续保留，任一必要读取失败时显示脱敏错误并保持 `readReady=false`，阻止预览、发布和恢复；刷新入口使用基础忙碌状态单独可用，成功重读后再恢复操作。既有预览版本、配置哈希、原子提交和操作归属校验保持。前端 `npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；真实 Tauri/WebView、工具原生配置并发、持久操作恢复、桌面读屏和 macOS/Linux 联合验证仍未验证，关联需求整项状态不提升。见[MCP工具同步首屏读取隔离](验证/2026-10-26-MCP工具同步首屏读取隔离.txt)。
I266 Skills 工具同步首屏读取隔离（2026-10-26，M5/M8/P6/T6，实施责任：Agent Dock开发）：Skills 列表、待恢复操作和选中 Skill 详情分别捕获读取结果；选中 Skill 路由必须成功核实详情，部分失败时保留成功列表或任务并显示脱敏错误，`readReady=false` 时阻止差异审查、发布和恢复，错误状态提供重试读取入口。状态刷新允许在读取未就绪时单独核对已登记操作；既有 Skill revision、绑定 revision、文件预览和恢复收据校验保持。前端 `npx tsc --noEmit`、`npm run build`、`git diff --check` 通过；真实 Tauri/WebView、Skills 原生目录并发、持久操作恢复、桌面读屏和 macOS/Linux 联合验证仍未验证，关联需求整项状态不提升。见[Skills工具同步首屏读取隔离](验证/2026-10-26-Skills工具同步首屏读取隔离.txt)。
I267 Prompt 工具同步待恢复读取隔离（2026-10-26，M6/P6/T6，实施责任：Agent Dock开发）：Prompt 工具同步将待恢复操作读取作为独立就绪边界；读取失败时保留旧列表并显示脱敏错误，`readReady=false` 时阻止预览、发布和恢复，错误状态提供同页重试；状态刷新在读取未就绪时仍可按原操作 ID核实。既有 Prompt 目标路径、文件哈希、原子发布和恢复收据校验保持。前端 `npx tsc --noEmit` 通过；真实 Tauri/WebView、Prompt 原生文件并发、持久操作恢复、桌面读屏和 macOS/Linux 联合验证仍未验证，关联需求整项状态不提升。见[Prompt工具同步待恢复读取隔离](验证/2026-10-26-Prompt工具同步待恢复读取隔离.txt)。
I268 聚合模型别名后端工具边界（2026-10-26，A1/A2/A3/A4/A5/A7，实施责任：Agent Dock开发）：`RoutingModelAliasWriteRequest` 和 `RoutingModelAliasDeleteRequest` 在 Domain 验证 `tool_id` 仅允许 Claude Code/Codex，与聚合写入请求的工具集合保持一致；不支持工具在进入 Repository 前返回 `unsupported_format`，因此不会写入操作收据或变更 `routing_model_aliases`。新增 Rust 夹具覆盖 Gemini CLI 伪造写入。`cargo test --offline --lib routing_model_alias_validation_rejects_unsupported_tool` 通过（1 项）；真实 Tauri、生产 SQLite、原生模型目录投影和跨平台仍未验证，关联需求整项状态不提升。见[聚合模型别名工具边界](验证/2026-10-26-聚合模型别名工具边界.txt)。
I269 路由策略工具范围后端门禁（2026-10-26，R1/R3/R4/R5/R6/R9/R10，实施责任：Agent Dock开发）：`ToolId::supports_routing()` 作为路由配置/队列读取与更新、健康与别名读取、仅允许 routing 数据源的路由日志筛选、工具 Routing 模式切换、路由默认 Provider 切换、故障转移队列写入和启停/熔断控制的 Domain/Repository 边界，允许集合固定为 Claude Code、Codex、Gemini CLI、Grok Build；不支持工具或非 routing 数据源在 Repository 或运行时控制前返回 `unsupported_format`，不创建路由配置、队列成员或操作收据，也不执行模式、默认 Provider 或启停/熔断状态变更。新增 Rust 夹具覆盖 Hermes 伪造队列请求、控制请求、读取请求、非 routing 数据源请求、模式切换和默认 Provider 切换。`cargo test --offline --lib routing_queue_validation_rejects_non_routing_tool`、`cargo test --offline --lib routing_control_rejects_non_routing_tool_before_runtime_or_database`、`cargo test --offline --lib routing_read_services_reject_non_routing_tool_before_database`、`cargo test --offline --lib routing_mode_and_provider_switch_reject_non_routing_tool_before_database` 均通过（各 1 项）；真实 Tauri、生产 SQLite、工具原生接管、监听生命周期及跨平台仍未验证，关联需求整项状态不提升。见[路由策略工具范围门禁](验证/2026-10-26-路由策略工具范围门禁.txt)。
I270 便携快照路由工具范围校验（2026-10-26，T19/P13/R3/A1/A3/A4/A7，实施责任：Agent Dock开发）：完整 `ADSN/1` 快照的 `tool_binding_list`、`routing_list` 和项目快照工具模式在 Domain 校验阶段统一检查路由能力；Routing 仅允许 Claude Code、Codex、Gemini CLI、Grok Build，Aggregation 及聚合成员仅允许 Claude Code/Codex。便携导入在 Repository 直接写入内部绑定、路由配置、成员和别名前拒绝不支持工具，避免绕过 Application Service 门禁。新增 `portable_snapshot_rejects_non_routing_tool_modes_and_members` Rust 夹具；`cargo test --offline --lib portable_snapshot_rejects_non_routing_tool_modes_and_members -- --nocapture` 及 `cargo test --offline --lib portable_snapshot_ -- --nocapture` 通过（1 项与 16 项）；真实云端导入、Tauri、生产 SQLite 和跨平台仍未验证，关联需求整项状态不提升。见[便携快照路由工具范围校验](验证/2026-10-26-便携快照路由工具范围校验.txt)。
I271 路由恢复意图工具范围门禁（2026-10-26，R3/R9/R10，实施责任：Agent Dock开发）：`routing_repository` 在保存 `routing.restore_modes` 前读取待恢复绑定并调用统一工具能力校验；恢复意图应用前再次校验工具和模式，Routing 只允许 `ToolId::supports_routing()`，Aggregation 只允许 Claude Code/Codex。非路由工具或不支持聚合的工具返回稳定 `unsupported_format`，拒绝进入模式切换、绑定更新或运行时启动，避免恢复意图成为绕过 I269/I270 的数据库旁路。新增 `routing_restore_intent_rejects_non_routing_tool_before_mode_change`；`cargo test --offline --lib routing_restore_intent_rejects_non_routing_tool_before_mode_change -- --nocapture` 通过。Codex 正常恢复、接管生命周期、真实 Tauri/生产 SQLite、系统密钥链和跨平台仍需联合验证，R3/R9/R10 整项状态不提升。见[路由恢复意图工具范围门禁](验证/2026-10-26-路由恢复意图工具范围门禁.txt)。
I272 原生重接管计划恢复意图读取门禁（2026-10-26，R10，实施责任：Agent Dock开发）：`routing_resume_repository::read_intent_list` 解析 `routing.restore_modes` 后逐项调用恢复意图工具能力校验，再进入 `prepare_resume_plan`、`read_resume_plan` 或提交流程；因此没有 `nativeTakeoverOperationId` 的伪造非路由条目也会被拒绝，不能被静默跳过。新增 `routing_resume_plan_rejects_non_routing_tool_intent_before_native_resume`；`cargo test --offline --lib routing_resume_plan_rejects_non_routing_tool_intent_before_native_resume -- --nocapture` 通过。真实原生重接管、Tauri 生命周期、生产 SQLite、系统密钥链和跨平台仍未验证，R10 整项状态不提升。见[原生重接管计划恢复意图门禁](验证/2026-10-26-原生重接管计划恢复意图门禁.txt)。
I273 项目回滚工具模式门禁（2026-10-26，P13/R3/A1/A3/A4/A7，实施责任：Agent Dock开发）：`project_repository::rollback_project_tools` 在恢复持久化回滚计划前校验模式值；Direct 保持项目配置语义，Routing/Aggregation 复用恢复意图能力校验，未知模式返回内部错误。这样即使回滚计划数据被篡改，也不会通过直接 SQL 更新把非路由工具切入 Routing/Aggregation。`cargo test --offline --lib project_apply_ -- --nocapture` 通过（7 项通过）；真实损坏 SQLite、Tauri、原生投影和跨平台仍未验证，关联需求整项状态不提升。见[项目回滚工具模式门禁](验证/2026-10-26-项目回滚工具模式门禁.txt)。
I274 路由恢复门禁后的 Rust 全量回归（2026-10-26，R3/R9/R10/P13，实施责任：Agent Dock开发）：新增 I271～I273 后执行 `cargo test --offline --lib --quiet`，1263 项通过、39 项忽略、0 失败，覆盖路由恢复、重接管计划、项目回滚及既有配置/同步/会话/用量夹具；保留 Hermes `write_memory` dead_code 警告。该结果不扩张真实工具兼容、Tauri 生命周期、系统密钥链、远端服务或跨平台验收结论。见[Rust 全量回归（恢复门禁后）](验证/2026-10-26-Rust全量回归-恢复门禁后.txt)。
I275 总览深度链接可访问性反馈（2026-10-26，P1/T2/M16，实施责任：Agent Dock开发）：`overview-page.tsx` 的深度链接输入使用 `aria-describedby` 关联“仅支持 Agent Dock 生成链接”的说明；预览结果以 `role=status` 和 `aria-live=polite` 通知异步状态，清除动作使用明确 `aria-label`，状态卡区域补充可识别标签。继续复用第三方 shadcn/ui 组件，不新增 CSS 语义类或改变 IPC/导入协议。`npm run build` 通过；真实 Tauri 深度链接、桌面读屏和跨平台仍未验证，P1/T2/M16 整项状态不提升。见[总览深度链接可访问性](验证/2026-10-26-总览深度链接可访问性.txt)。
I276 总览状态区域语义化（2026-10-26，P1/T2/M16，实施责任：Agent Dock开发）：总览状态卡使用带 `aria-labelledby` 的语义 `section` 和隐藏标题，避免把 `aria-label` 放在普通 `div` 上导致辅助技术忽略区域名称；不新增 CSS 语义类，不改变状态数据、路由或 shadcn/ui 组件边界。`npm run build` 通过；真实桌面读屏、键盘和 macOS/Linux 仍未验证，关联需求整项状态不提升。见[总览状态区域语义化](验证/2026-10-26-总览状态区域语义化.txt)。
I277 Provider 差异与用量图例语义化（2026-10-26，P2/U5/M16，实施责任：Agent Dock开发）：Provider 编辑表单的未保存差异区域使用 `section[aria-labelledby]` 和可见标题；年度用量图例使用 `role=group` 暴露区域名称，避免普通容器上的 `aria-label` 被忽略。继续复用第三方 shadcn/ui 组件，不改变 Provider 保存、用量统计或图表数据口径。`npm run build` 通过；真实桌面读屏、图表键盘交互和跨平台仍未验证，关联需求整项状态不提升。见[Provider差异与用量图例语义化](验证/2026-10-26-Provider差异与用量图例语义化.txt)。
I278 CLI 命令主窗口门禁（2026-10-26，T6/T7/T8/M16，实施责任：Agent Dock开发）：CLI 发现、版本检查、通用安装和通用升级入口均接收 `WebviewWindow` 并复用 `require_snapshot_window`，在任何数据库读取、本机 PATH/版本进程探测或安装/升级参数处理前拒绝非 `main` 窗口；受管 Codex 与批次命令继续保持同一边界。无新增依赖、迁移或数据字段。`cargo test --offline cli_batch --lib` 通过（16 项通过、1 项忽略、0 失败），真实 Tauri/WebView、外部 CLI 和跨平台未验证，关联需求整项状态不提升。见[CLI命令主窗口门禁](验证/2026-10-26-CLI命令主窗口门禁.txt)。
I279 应用级命令主窗口门禁（2026-10-26，T1/T15/R10/M16，实施责任：Agent Dock开发）：`app_initialize`、`app_get_paths`、`app_open_directory`、`app_get_runtime_status` 和 `app_prepare_close` 均接收 `WebviewWindow` 并复用 `require_snapshot_window`，非 `main` 窗口不能读取固定路径、打开外部目录或触发路由恢复/退出编排；退出准备失败仍执行既有 CLI 准入恢复。无新增依赖、迁移或数据字段。`cargo test --offline cli_batch --lib` 通过（16 项通过、1 项忽略、0 失败），真实 Tauri/WebView、关闭流程、外部文件管理器及跨平台未验证，关联需求整项状态不提升。见[应用级命令主窗口门禁](验证/2026-10-26-应用级命令主窗口门禁.txt)。
I280 本地敏感命令主窗口边界统一（2026-10-26，P1/P2/R3/R10/T1/T3/T4/T9/T13/T14/U2/U3/U4/U5/U6/U9/U10/M16，实施责任：Agent Dock开发）：账号、备份、深链、路由控制、设置、工具配置、用量/价格及 WSL 命令均接收 `WebviewWindow` 并在业务逻辑前复用 `require_snapshot_window`；非 `main` 窗口不能读取或修改本地 SQLite/固定文件、执行本机进程、触发路由控制、打开外部恢复操作或访问 WSL。无新增依赖、迁移或数据字段。`cargo check --offline`、`cargo test --offline cli_batch --lib`（16 项通过、1 项忽略、0 失败）和 `npm run build` 通过，构建保留既有主 chunk 警告；真实 Tauri、系统回调、密钥链、WSL、桌面 WebView 与跨平台未验证，关联需求整项状态不提升。见[本地敏感命令主窗口边界统一](验证/2026-10-26-本地敏感命令主窗口边界统一.txt)。
I281 WSL 路径预览输出校验（2026-10-26，T9，实施责任：Agent Dock开发）：`wsl.exe -d <发行版> -- wslpath -w <Linux绝对路径>` 的输出必须经过单行、绝对盘符/UNC、控制字符和 `..` 片段校验；多行或相对结果返回不可用，不进入任何原生文件读写或工具执行。无新增依赖、迁移或数据字段。`cargo test --offline wsl --lib` 通过（5 项通过、0 失败），真实 WSL、权限、工具执行归属、Tauri 和跨平台未验证，T9 整项状态不提升。见[WSL路径预览输出校验](验证/2026-10-26-WSL路径预览输出校验.txt)。
I282 WSL 发行版标识校验（2026-10-26，T9，实施责任：Agent Dock开发）：路径预览请求的发行版标识除长度、控制字符和前导连字符外不得包含 `/`、`\\` 或 `:`，防止路径型字符串进入 `wsl.exe -d` 的发行版身份边界；仍只执行已发现发行版的只读路径预览。无新增依赖、迁移或数据字段。`cargo test --offline wsl --lib` 通过（6 项通过、0 失败），真实 WSL 命名、Tauri、权限、工具归属和跨平台未验证，T9 整项状态不提升。见[WSL发行版标识校验](验证/2026-10-26-WSL发行版标识校验.txt)。
I283 快照与资源导入主窗口门禁（2026-10-26，P1/P2/P13/M1/M5/M6/T19/M16，实施责任：Agent Dock开发）：通用配置快照、Provider、MCP、Prompt 和项目快照导入命令接收 `WebviewWindow`，并在调用 Snapshot/Provider/MCP/Prompt/Project Service 前复用 `require_snapshot_window`。导出命令已有门禁保持不变；无新增依赖、迁移或数据字段，前端 invoke 合同不变。`cargo check --offline` 与 `git diff --check` 通过，真实 Tauri、SQLite 并发、系统密钥链、原生投影及跨平台未验证，相关需求整项状态不提升。见[快照导入主窗口门禁](验证/2026-10-26-快照导入主窗口门禁.txt)。
I288 官方订阅 Provider 路由默认拒绝（2026-10-26，R11，实施责任：Agent Dock开发）：新增领域规则 `is_official_subscription`，对官方分类且 OAuth 认证的 Provider 统一视为订阅账号。路由队列、聚合成员、模型别名、工具模式默认项、原生接管资格和运行时选择同时增加该门禁；数据库中被错误写成 `allowed/verified` 也不能绕过。官方 API Key Provider 的既有核验路径不变。新增 Rust 回归夹具并通过路由队列定向测试、`cargo check --offline` 和差异检查。真实官方账号兼容性、Codex 例外、系统密钥链、Tauri 和跨平台仍未验证，不提升 R11 整项状态。见[官方订阅 Provider 路由默认拒绝](验证/2026-10-26-官方订阅Provider路由默认拒绝.txt)。
I289 MCP 原生配置发现导入（2026-10-26，M1/M2/M3/M5/P6/T6，实施责任：Agent Dock开发）：MCP 导入页新增 Claude Code、Gemini CLI、Codex 工具选择和只读发现入口。Application 依据 `mcp_user_projection` 契约、当前平台、CLI 代次、观察版本和固定路径读取配置，仅返回路径标识、版本、哈希摘要及脱敏预览；预览继续复用既有敏感字段提取、密钥链缓存和导入事务。未核实工具、版本、路径或格式统一返回 `unsupported_version`，不开放写入。文件上传入口保持兼容。`cargo check --offline`、`npx tsc --noEmit`、`npm run build`、`git diff --check` 及 MCP 定向测试通过；真实桌面环境、系统密钥链、跨平台和其他版本仍未验证，关联需求整项不提升。见[MCP 原生配置发现导入](验证/2026-10-26-MCP原生配置发现导入.txt)。
I290 远端归档清理状态反馈（2026-10-26，T3/T4/T19，实施责任：Agent Dock开发）：上传完整快照页面改正远端残留状态提示，明确用户可在同步归档页按强 ETag 核验后执行条件清理。复用现有 WebDAV/S3 条件删除、恢复、待处理列表和操作收据，不新增协议、依赖或数据库字段。`remote_archive_cleanup` 10 项、WebDAV 上传清理 15 项、TypeScript 检查和差异检查通过；真实公网、Tauri、密钥链和跨平台仍未验证，关联需求整项不提升。见[远端归档清理状态反馈](验证/2026-10-26-远端归档清理状态反馈.txt)。

I291 实施结果（2026-10-26）：§10.3 只读候选合同已贯通 Domain → RoutingService → 主窗口 Command → 类型化 API → 聚合别名编辑器。生成不写库或预留名字，显式添加仍复用原别名保存事务；已有映射提示列表编辑，不替换草稿。列表读取采用 loading/ready/error 状态，只有 ready 允许生成和保存，失败保留草稿并提供显式重试，不把失败显示为空列表。新增 5 项候选测试和聚合模块 13 项回归通过，涵盖重开/改名复用、全部后缀占用、最长 199 字符、中文 slug、默认原始模型冲突、不合格成员及预览后并发占用；Rust 检查、前端生产构建、差异检查通过。浏览器真实组件/API 替身交互通过，含列表延迟/失败/重试，不代表真实 Tauri 或原生工具。原生模型目录/聚合投影、真实账号和跨平台仍未完成或未验证，A1/A2/A3 整项不提升。见[聚合模型别名候选生成](验证/2026-10-26-聚合模型别名候选生成.txt)。

I292 实施结果（2026-10-26）：§12.4 的可选项目 revision 前置条件已接通既有项目预检/确认链，在收据重放后、同一 SQLite 事务联合读取项目版本和快照正文，过期请求不写绑定/收据。主窗口确认沿用严格冲突拒绝分支，冻结原请求与 UUID，结果不明或无效回执保留原 ID 重试；同步防重与对话框/窗口关闭守卫覆盖提交期，错误使用既有 shadcn/ui Alert 和前景主题令牌。新增 5 项及项目相关 38 项回归通过，Rust 检查、前端构建及差异检查通过；完整工作区的 API/窗口事件替身与四组主题/宽度检查留证，不代表真实 Tauri/原生工具。项目多资源原生投影、历史恢复、逐项冲突选择及跨平台仍未完成或未验证，P13/P14 整项不提升。见[项目应用预检版本与原操作重试](验证/2026-10-26-项目应用预检版本与原操作重试.txt)。

I293 实施结果（2026-10-26，P13/P14，局部）：§12.4 的 configurationDiff 已接通既有项目预检、内部提交、持久收据与原 ID 重试；Repository 在同一事务以三类完整绑定、工具绑定及引用冲突计算 currentStateHash，主窗口确认冻结项目 revision 与摘要。新增绑定即使不在项目快照中且未触发旧版资源冲突，也会因摘要变化整批拒绝。快照外绑定展示为禁用而非删除，Prompt 顺序按既有规则归零；KeepLocal 回执记录有效快照的实际差异，旧回执缺失字段时保留未记录语义。新增 10 项包含于项目相关 48 项通过；Rust 检查、前端构建、差异检查及工作区隔离替身交互/四组弹窗布局检查留证。原生多资源投影、历史正文恢复、逐项冲突决议与真实跨平台仍未完成或未验证，不提升关联需求整项状态。见[项目配置差异与预检摘要](验证/2026-10-26-项目配置差异与预检摘要.txt)。

I294 实施结果（2026-10-26，P13/P14，局部）：§12.4 的逐项决议已接通原project_apply命令、类型化API与主窗口。去重选项按工具/实体/路径归属，完整决议经原项目版本与完整观察摘要复核后生成有效快照；决议预览只登记收据不改绑定，确认/失败回滚/原ID重放沿用原事务和恢复点。前端强制先看处理后差异，修改选择重新预览，结果未知锁定原决议；未保存与忙碌保护覆盖关闭/离页。新增12项包含于项目相关60项通过，Rust检查、前端构建及工作区显式替身闭环/四组弹窗布局检查留证。内部模式切换与直连/路由Provider指针经真实SQLite验证，仍明确原生投影pending；历史正文恢复、原生多资源发布及跨设备真实联合未由本增量完成，不提升关联需求整项状态。见[项目逐项冲突决议](验证/2026-10-26-项目逐项冲突决议.txt)。

I295 实施结果（2026-10-26，P6/P7/P13/P14/M3/M4，局部）：§12.4 的同文件多资源组合已实现并接入 Provider JSON/TOML 和 MCP 单条/批量预检与发布，逐项核对归属和实际语义；重复/祖先重叠、范围外修改及未知格式稳定拒绝，无变化步骤保留当前代原字节。既有整文件 group、加密恢复点、重算、原ID/pending和收据提交复用，dotenv与生产兼容范围不扩大。相关回归91项通过（含新增12项）、6项真实环境测试忽略，Rust检查通过；初次JSON重复同步换行差异已修正并留证。项目多工具发布、Skills目录联合发布、历史正文恢复与真实CLI/系统密钥链/Tauri/跨平台联合仍未完成或未验证，关联需求整项状态保持。见[同文件多资源投影](验证/2026-10-26-同文件多资源投影.txt)。

I296 实施结果（2026-10-26，P13/P14，局部）：原项目检查/决议与内部提交核心已提取复用，增加后端零写入准备和来源完整复核后的延后内部提交；进程内计划私有冻结原请求、项目实际版本、原/有效快照及完整原观察摘要，原生接管在准备/提交均拒绝。原project_apply仍单事务，收据/回滚与native pending语义保持。项目相关73项通过（含新增13项），Rust检查、定向格式和差异核对通过；SQL和真实外层COMMIT失败、并发一次提交、原ID/重开重放已留证。准备接口尚未接原生编排，新增dead_code如实保留；§20.2已登记项目模型映射/工具专属配置输入缺口。原生联合发布、Skills目录、历史正文及真实Tauri/跨平台仍未完成或未验证，不提升整项状态。见[项目应用准备与延后提交](验证/2026-10-26-项目应用准备与延后提交.txt)。

I297 实施结果（2026-10-26，P13/P14，局部）：选中 Provider 的默认模型、完整模型映射、启停/顺序及存在/版本已进入项目快照，接通原采集、保存、冲突决议、完整摘要、内部 CAS 增删改和可逆回滚。旧快照未记录时保持当前模型，不猜测历史；项目导出 v3、旧格式门禁和便携绑定版本重映射接通。新增15项真实SQLite用例，联合183通过/3忽略；最后模型归属采集及单次集合查询调整后定向102通过，Rust检查、前端构建、实际组件隔离键盘/主题/宽度核对通过。未知非空专属patch稳定拒绝，原生多资源发布/历史正文/真实跨平台仍未完成或未验证；内部提交继续明确native pending，不提升整项。见[项目模型绑定快照](验证/2026-10-26-项目模型绑定快照.txt)。

I298 实施结果（2026-10-26，P13/P14，局部）：后端prepare_apply在原SQLite事务内冻结有效目标与真实资源数据库来源、凭据引用、原生快照和最新归属；apply_prepared先重放收据，再同事务重建计划和来源，拒绝同版本正文/引用/归属漂移。缺失/未知版本不使用占位值，快照外禁用、多工具/多路径、预算和错误脱敏已实现。项目回归105通过，最终来源专项18通过；Rust检查、定向格式、差异/空白与77编号核对通过。保留40项dead_code（23既有、17新增来源尚未接生产编排），普通project_apply与native pending保持原语义。未访问真实工具文件、密钥链或Skill字节，原生多工具pending/逐文件归属及恢复编排仍未完成；真实桌面/跨平台未验证，不提升整项状态。见[项目发布来源冻结](验证/2026-10-26-项目发布来源冻结.txt)。

I308 项目 Skills 受限联合发布（2026-10-28，P13/P14/M12/T14，局部）：项目原生授权阶段从当前平台固定 Skills 契约读取既有目标目录，生成逐文件锁目标和 `tool.skill.<UUID>.<relative_path>` 身份；组合阶段重新核实源文件正文、目标哈希、已有单 Skill ownership 和完整文件集合，只开放固定 `skills/agent-dock-<UUID>` 目录的既有文件更新。项目完成收据新增 Skill 文件清单、源摘要和目标摘要，后续项目来源查询可识别该归属；项目文件上限放宽到10004，普通单工具配置仍为8；发布/恢复后恢复 Skill 执行位。新增/删除/禁用清理、目录形状转换、非ASCII文件名和目标目录缺失保持稳定不支持。`cargo check --offline`、项目投影定向41项、发布意图14项、完整 Rust 回归1426项通过/39项忽略和格式检查通过；真实CLI/密钥链/Tauri/用户目录、macOS/Linux和项目Skills目录全量联合仍未验证，P13/P14/M12/T14及全部77项整体状态不提升。见[项目Skills受限联合发布](验证/2026-10-28-项目Skills受限联合发布.txt)。
### I309 可移植 Skill 路径大小写冲突门禁（2026-10-28）

`platform::snapshot_resources::capture_skill` 在完成同句柄读取并排序后，统一按小写相对路径建立集合；集合重复时返回 `path_conflict`，不进入 `content_hash` 校验或快照正文生成。这样固定 Skills 源目录在 Windows 与大小写敏感文件系统上具有相同的逻辑文件身份，项目原生 Skills 受限联合发布和可移植快照共用该边界。该增量只收紧歧义路径拒绝，不开放项目 Skills 新增、删除、禁用清理或非 ASCII 文件名。

回归：`snapshot_resources::tests` 两项通过；真实生产目录、跨进程竞争、Tauri/WebView 与 macOS/Linux 仍待核实。

I310 项目 Skill 首次目录创建边界（2026-10-28，P13/P14/M12/T14）：项目原生发布在暂存 Skill 文件前，针对已通过 `is_skill_path_id` 和当前契约授权的目标调用 `native_skills::directory(parent, true)`，逐级核对父目录为普通目录并拒绝符号链接、Windows 重解析点，再创建缺失目录。这样首次发布到尚未存在的固定 `skills/agent-dock-<UUID>` 目录可以进入既有私有暂存、fsync、原子发布和恢复流程；普通工具配置仍不创建父目录，目录安全和既有恢复点契约不变。该边界不开放 Skill 新增/删除/禁用清理、目录形状转换、非 ASCII 文件名或默认路径。

I311 项目 Skill 新增文件受限发布（2026-10-28，P13/P14/M12/T14）：授权阶段在同一凭据和目标锁编排之前读取固定源目录与工具目录，将源清单中新文件加入完整目标集，并保留目标已有文件的原哈希；目标与源的大小写折叠冲突返回 `path_conflict`。组合阶段允许已有项目归属的新增文件以 `before_exists=false` 进入既有暂存、fsync、原子创建和完成收据；若旧归属文件从源清单消失，仍返回 `unsupported_version`，删除、禁用清理、目录形状转换和非 ASCII 文件名继续由单 Skill 同步或待决门禁处理。普通工具配置目标集与恢复点模型不变。

I312 项目 Skill 新增文件完成与恢复边界（2026-10-28，P13/P14/M12/T14）：项目完成与续交链按 `before_exists` 区分新增文件和既有文件。新增文件不要求首写或操作回滚加密恢复点；完成时快照的 `restore_backup_id` 保持为空，但实际写入仍记录 `last_written_at`；若发现新增文件存在首写恢复点则返回 `backup_unavailable`。续交时缺失的新增目标按空正文/空哈希参与原计划重组，发布计划使用 `before_hash=None`，目标已存在 after 时跳过重写；核验特判缺失新增文件，仍拒绝外部创建的空文件与其他哈希冲突。通用回滚继续按 after 哈希删除新增文件，未扩大删除/禁用清理、目录形状转换、非 ASCII 文件名或跨设备恢复范围。
I313 项目 Skill 中断续交的父目录恢复边界（2026-10-28，P13/P14/M12/T14）：续交在重新准备缺失或未达到 after 哈希的 Skill 文件前，复用首次发布的 `native_skills::directory(parent, true)` 逐级路径核验和缺失父目录创建；这样中断后固定 Skill 目录被外部清理时，仍可在暂存和原子发布前恢复安全目录结构。已达到 after 哈希的目标继续跳过写入；普通配置文件不进入该分支。无新增 IPC、迁移或依赖，删除/禁用清理、目录形状转换、非 ASCII 文件名和跨设备恢复门禁保持不变。

I314 项目原生新增零字节文件发布边界（2026-10-28，P13/P14/M12/T14）：项目发布与续交统一使用 `!before_exists || before_hash != after_hash` 判断是否需要发布，避免新增零字节文件因空正文哈希相同而被误判为无变化。该判断同时用于预览变更标记、Skill 父目录核验、暂存校验和原子发布；既有文件同哈希仍登记完整读回收据但不重写。无新增 IPC、迁移或依赖，真实生产工具目录、Tauri、系统密钥链、跨进程竞争和非 Windows 联合仍待核实。

I315 项目原生 Skill 执行权限续交边界（2026-10-28，P13/P14/M12/T14）：项目续交发现目标正文已经达到 `after_hash` 时，仍按冻结投影重新核对并恢复 Skill 执行位，再跳过正文重写；正文发布后在权限恢复阶段中断不会把“正文已完成”误当作“文件完整完成”。既有首次发布和需要重写的续交复用同一权限恢复函数，缺失执行权限计划继续返回冲突。无新增 IPC、迁移或依赖，Unix 实际模式位、真实 CLI 和跨平台联合仍待核实。

I316 项目原生 Skill 执行位漂移门禁（2026-10-28，P13/P14/M12/T14）：项目投影为每个已有 Skill 文件冻结原始执行位；预览、首次发布预备和续交原子发布前，当目标正文仍等于 `before_hash` 时重新读取并核对执行位，漂移返回 `external_modified`，避免在正文哈希不变时覆盖外部权限变更。目标已等于 `after_hash` 时不按 before 权限拒绝，继续由既有续交权限恢复逻辑修正到 after 执行位。非 Skill 文件不记录权限字段，新增目标没有 before 执行位。无新增 IPC、迁移或依赖；Unix 实际模式位、真实 CLI 和跨平台联合仍待核实。

### I317 分页游标溢出门禁（2026-10-28）

分页 Repository 在解析 `u32` 游标后先计算 `offset.checked_add(limit)`。当下一页游标无法表示时返回稳定 `invalid`，不进入 SQLite 查询，也不在 debug 构建 panic 或在 release 构建回绕。该门禁覆盖 Provider、备份、Prompt、MCP、项目、Skills、Skill 恢复和用量明细/路由日志；正常游标和既有分页排序、页面大小不变。无新增 IPC、迁移或依赖；真实 Tauri IPC、并发数据变化和跨平台联合仍待验证。

### I318 用量明细损坏 ID 门禁（2026-10-28）

`request_logs.attempt_id` 是请求明细的外部身份，Repository 读取时必须严格解析 UUID。解析失败返回脱敏 `internal` 错误，不将损坏值替换为 `Uuid::nil()`，避免前端展示不可定位或相互碰撞的伪请求。请求详情原有的归属、重试和保留期校验不变；无新增 IPC、迁移或依赖，真实生产 SQLite 损坏恢复与桌面联合仍待验证。

### I319 用量明细归属 ID 门禁（2026-10-28）

`request_logs.provider_id` 和 `session_id` 的 `NULL` 继续表示确实没有归属；非空值必须严格解析为 UUID。解析失败返回脱敏 `internal` 错误，不把损坏归属转换为 `None`，避免 Provider、会话筛选和请求详情归属被静默改变。无新增 IPC、迁移或依赖；真实生产 SQLite 损坏恢复与桌面联合仍待验证。

### I320 备份读取完整性门禁（2026-10-28）

备份列表 `read_backup` 对主键和非空 `operation_id` 严格解析 UUID；`file_size` 必须能无损转换为 `u64`，负值通过数据库转换错误拒绝。数据库备份和工具备份清理候选沿用同一文件大小边界，禁止把损坏值静默降级为 0。该增量只收紧读取和清理候选的损坏数据边界，不改变备份加密、恢复点保护、清理授权或保留策略；无新增 IPC、迁移或依赖。真实生产 SQLite 损坏恢复、备份目录并发、系统密钥链、Tauri 和跨平台联合仍待验证。

### I321 会话索引数值完整性门禁（2026-10-28）

会话文件列表读取时，`file_size` 和 `byte_offset` 必须能无损转换为 `u64`；会话消息读取时，`sequence` 也必须满足同一边界。负值通过数据库转换错误拒绝，避免损坏 SQLite 记录被静默归零后影响索引续读和消息分页游标。该增量不改变日志解析、会话搜索、消息分页或恢复命令策略；无新增 IPC、迁移或依赖。真实生产 SQLite 损坏恢复、原生会话日志并发、Tauri 和跨平台联合仍待验证。

### I322 资源绑定版本完整性门禁（2026-10-28）

MCP、Prompt 和 Skill 绑定读取时，`revision` 必须能无损转换为 `u64`；负值通过数据库转换错误拒绝，不再静默变成 0，避免损坏版本影响编辑 CAS、启停和同步归属判断。该增量不改变资源编辑、同步、CAS、原生投影或恢复策略；无新增 IPC、迁移或依赖。真实生产 SQLite 损坏恢复、原生目录、系统密钥链、Tauri 和跨平台联合仍待验证。

### I323 会话项目归属完整性门禁（2026-10-28）

会话详情读取时，`sessions.project_id` 的 SQL `NULL` 继续表示没有项目；非空值必须严格解析为 UUID，损坏值返回脱敏内部错误，不转换为 `None`，避免项目筛选、详情和导出静默丢失归属。该增量不改变会话扫描、搜索、消息展示、导出或恢复命令策略；无新增 IPC、迁移或依赖。真实生产 SQLite 损坏恢复、原生会话日志并发、Tauri 和跨平台联合仍待验证。

### I324 会话 Token 完整性门禁（2026-10-28）

会话详情读取时，`input_tokens` 和 `output_tokens` 的 SQL `NULL` 继续表示缺失；非空值必须能无损转换为 `u64`，负值通过脱敏内部错误拒绝，避免 Token 统计和输出速率样本被静默改成未知。该增量不改变扫描解析、统计汇总、费用口径或输出速率公式；无新增 IPC、迁移或依赖。真实生产 SQLite 损坏恢复、原生日志并发、Tauri 和跨平台联合仍待验证。

### I325 重试趋势输出速率一致性（2026-10-28）

UTC 日趋势查询命中在线明细路径时，输出速率样本必须与归档和非整日明细路径使用同一公式：以唯一最终尝试的完整请求耗时为分母，累计同一逻辑请求全部上游尝试的输出 Token；不能只读取最终尝试的 `output_tokens`。该增量只修正在线趋势 SQL 和回归夹具，不改变请求归属、失败率、缓存命中率、费用或数据库结构；真实路由、Provider、Tauri 和跨平台联合仍待验证。

### I326 模型价格版本完整性门禁（2026-10-28）

全局 `model_pricing.revision` 读取时必须能无损转换为 `u64`；损坏的负值通过数据库转换错误拒绝，不能静默降级为 0，否则会把无效价格版本当作有效 CAS 初始版本。该增量只收紧价格读取和回归夹具，不改变价格计算、Provider 覆盖价格、导入规则或数据库结构；真实生产 SQLite 损坏恢复、外部价格源、Tauri 和跨平台联合仍待验证。

### I327 会话索引游标完整性门禁（2026-10-28）

会话索引续读读取 `session_files.file_size` 和 `byte_offset` 时必须能无损转换为 `u64`；负值通过数据库转换错误拒绝，不能在 `session_file_cursor` 中静默转换为 0 后继续扫描。该增量只收紧续读游标读取和回归夹具，不改变日志解析、索引事务、会话搜索或数据库结构；真实原生日志、生产 SQLite、Tauri 和跨平台联合仍待验证。

### I328 会话重扫历史用量完整性门禁（2026-10-28）

会话重扫在同一语义事件缺少新用量而继承旧 `request_logs` 用量时，输入、输出、缓存读取和缓存写入 Token 的非空值必须能无损转换为 `u64`；负值通过内部错误拒绝，不能静默变成 `None` 并生成未知计费结果。该增量只收紧历史用量继承和回归夹具，不改变日志解析、去重、计费公式或数据库结构；真实原生日志、生产 SQLite、Tauri 和跨平台联合仍待验证。

### I329 用量明细数值完整性门禁（2026-10-28）

用量明细读取必须保留 SQL `NULL` 的未知语义；非空 `status_code` 必须能转换为 `u16`，非空输入/输出 Token、延迟、首字节延迟和费用必须能转换为 `u64`。超出范围的损坏值通过数据库转换错误拒绝，不能静默转换为 `None`；该增量不改变统计公式或数据库结构，真实生产日志、Tauri 和跨平台联合仍待验证。

### I330 同步状态冲突数完整性门禁（2026-10-28）

同步操作状态读取时，缺失 `conflictCount` 继续兼容为 0；非空值必须能无损转换为非负 `u32`，负数、非数字和超范围值通过内部错误拒绝，不能静默归零或截断。该增量只收紧状态读取和回归夹具，不改变同步传输、冲突合并、远端清理或数据库结构；真实远端、生产 SQLite、Tauri 和跨平台联合仍待验证。

### I331 路由与 Skill 恢复收据损坏门禁（2026-10-28）

路由控制操作重放在终态 `cursor_json.error` 存在时必须严格反序列化为 `CommandError`；字段存在但类型、枚举或结构损坏时返回稳定 `internal`，不能把损坏收据降级成通用 `conflict`。错误字段缺失仍保留原有“操作已结束，请使用新的操作 ID 重试”冲突语义。

Skill 恢复状态读取对 `activeRecoveryRequest` 和 `installPlan` 区分缺失与损坏：字段缺失继续分别表达无待处理请求或 `plan_missing`，字段存在但不能按受限 DTO 解码时进入 `Conflict`，分别返回 `recovery_request_invalid` 或 `plan_invalid`，且不可执行完成/放弃。该层不尝试从当前文件系统重建正文、请求或计划，也不改变恢复锁、操作归属和原子发布边界。

实现位置为 `repository/routing_repository.rs` 与 `application/skill_recovery_service.rs`；新增隔离 SQLite/临时文件回归覆盖路由错误收据、Skill 损坏计划和损坏待处理请求，并保留旧计划缺失测试。无新增 IPC、迁移或依赖；真实生产数据库损坏、CLI、系统密钥链、Tauri 及跨平台仍待验证，不解除路由聚合、原生写入或全部77项门禁。

### I332 用量趋势聚合数值完整性门禁（2026-10-28）

用量趋势的在线明细路径、日汇总路径和用量摘要读取聚合结果时，非空计数、Token、费用、延迟、输出速率 Token 总量及持续时间统一按非负 `u64` 严格转换；负值或超范围整数通过 `FromSqlConversionFailure` 转为内部错误。SQL `NULL` 仍保留为未知，不把未知改成 0；输出速率仅在已通过完整性核对且持续时间大于 0 时计算。该收紧覆盖原先 `and_then(...ok())`、`unwrap_or(0)` 的统计读取点，不改变趋势分组、重试累计、费用、失败率、缓存命中率或归档边界。

实现位置为 `repository/usage_repository.rs`，新增回归在 `tests/usage_request.rs` 使用隔离 SQLite 夹具同时验证负 Token 会使趋势和摘要返回内部错误；无新增 IPC、迁移或依赖。真实生产日志、路由流量、Tauri 与跨平台联合仍待验证。

### I333 同步状态收据字段完整性门禁（2026-10-28）

同步状态读取对持久化游标中的 `direction`、`targetId`/`target_id` 和 `phase` 区分缺失/NULL 与损坏值。缺失继续表达旧收据未记录该字段；存在值必须分别属于 `pull`、`push`、`bidirectional`，目标标识满足 ASCII 标识边界，阶段满足长度和可打印字符边界。类型错误、未知枚举、空值或越界内容返回内部错误，不转成 `None` 后继续展示可恢复状态。`conflictCount` 的 I330 非负整数门禁同时保留。

实现位置为 `repository/operation_repository.rs`，新增隔离 SQLite 回归覆盖三类损坏字段并保留安全收据、非同步操作和冲突数回归。无新增 IPC、迁移或依赖；真实 WebDAV/S3、生产 SQLite 恢复、Tauri 与跨平台联合仍待验证，不解除同步整项门禁。

### I334 通用操作结果版本完整性门禁（2026-10-28）

通用操作状态的 `cursor.result.revision` 若存在，必须严格解析为非负 `u64`；类型错误、负值或超范围值返回内部错误。字段缺失或没有结果的旧操作仍表达无版本收据并返回 `None`。该校验在操作状态读事务内完成，不从文件、前端或当前数据库版本推断替代值。

实现位置为 `repository/operation_repository.rs`，新增隔离 SQLite 回归覆盖损坏结果版本；无新增 IPC、迁移或依赖。真实生产收据恢复、Tauri、跨平台及各外部工具联合仍待验证，不解除操作状态或全部77项门禁。

### I344 项目 Skill 目录缺失时的删除续交（2026-10-28）

项目 Skill 禁用或删除的授权阶段在固定目标目录已被外部删空时，从同工具固定 Skill 根下的 `tool_snapshots` 读取既有文件相对路径，逐项通过跨平台相对路径校验后重新进入目标集；不读取或猜测目录外文件。组合阶段允许已不存在的旧归属文件以 `before_exists=false` 形成删除终态，发布和续交阶段将该终态视为已完成，不调用普通文件删除；仍存在的文件继续要求原哈希、目标锁和外部变化核对。新增授权路径恢复和缺失删除边界回归，项目投影发布/恢复回归保持通过。实现位置为 `application/project_projection_service/authorization.rs`、`application/project_projection_service.rs`、`application/project_projection_service/publication.rs`、`application/project_projection_service/recovery.rs`；无新增 IPC、迁移或依赖。验证证据见[项目 Skill 目录缺失删除续交](验证/2026-10-28-项目Skill目录缺失删除续交.txt)。真实 CLI、系统密钥链、Tauri/WebView、跨进程非协作写入及 macOS/Linux 联合仍待验证，非 ASCII 文件名、目录形状转换和跨设备重关联继续保持既有门禁。

### I345 路由接管与恢复修订溢出门禁（2026-10-28）

路由恢复计划、接管令牌、工具绑定修订以及启动/直连恢复递增统一使用 checked arithmetic；修订达到 `u64` 或 SQLite 可表示上限时返回稳定冲突/恢复错误，不推进文件发布、数据库终态或监听状态。活动接管收据校验同样使用 checked arithmetic，避免溢出后错误接受不一致收据。实现位置为 `repository/routing_resume_repository.rs`、`repository/routing_takeover_repository.rs`、`repository/routing_restore_repository.rs` 与 `repository/routing_repository.rs`；新增路由接管定向回归，无新增 IPC、迁移或依赖。真实 Provider、系统密钥链、Tauri/WebView、跨进程非协作写入及 macOS/Linux 联合仍待验证；本增量不解除路由聚合或全部 77 项外部环境门禁。

### I346 MCP 版本输入 SQLite 范围门禁（2026-10-28）

MCP 编辑、绑定启停、批量启停和删除在构造 SQL 参数前，必须将请求中的 `u64` 版本无损转换为 SQLite `i64`；超出范围时返回 `invalid_input`，不能通过无符号到有符号的截断把版本折叠成负数。实现位置为 `repository/mcp_repository.rs` 的 CRUD 路径，回归位于 `tests/mcp_editor.rs`；无新增 IPC、迁移或依赖。该门禁只保护请求输入与 CAS 版本边界，不改变 MCP 配置、凭据或原生同步范围。

### I347 Prompt 版本输入 SQLite 范围门禁（2026-10-28）

Prompt 正文编辑、单个/批量绑定启停和删除在构造 SQL 参数前，必须将请求中的 `u64` CAS 版本无损转换为 SQLite `i64`；超出范围时返回 `invalid_input`，不能通过截断把版本折叠成负数。实现位置为 `repository/prompt_repository.rs`，回归位于 `tests/prompt_editor.rs`；无新增 IPC、迁移或依赖。该门禁只保护 Prompt CRUD 的版本输入与持久化边界，不改变正文格式、原生投影或恢复范围。

### I348 工具绑定版本递增前置门禁（2026-10-28）

工具模式切换和路由 Provider 切换必须在任何 SQL 更新前计算下一绑定版本并确认不超过 SQLite `i64` 上限；当前版本为 `i64::MAX` 时返回 `conflict`，不执行 `revision=revision+1`，不产生成功操作收据。实现位置为 `repository/tool_repository.rs`，回归位于 `tests/tool_mode.rs`；无新增 IPC、迁移或依赖。该门禁只收紧版本递增顺序，不改变路由策略或原生投影范围。

### I349 路由策略与恢复设置版本递增门禁（2026-10-28）

路由策略保存、退出直连绑定、启动恢复，以及 `routing.restore_modes` / `routing.restore_error` 设置和原生重接管计划的持久化，必须在版本递增 SQL 前检查下一版本能否由 SQLite `i64` 精确表示，并写入该明确整数值。达到上限时返回 `conflict`；同一事务内的绑定、设置和操作收据全部回滚，不把溢出整数存成 SQLite REAL，也不清除原恢复依据。新建设置仍从 0 开始，新建路由策略从 1 开始；到达上限的合法完成操作仍允许按原 ID 重放，已恢复绑定的重复启动不再次递增。实现位置为 `repository/routing_repository.rs` 和 `repository/routing_resume_repository.rs`；无新增 IPC、迁移或依赖，不扩大外部 CLI、凭据或跨平台门禁。验收与证据见[逐项交付记录 I349](验收记录.md#i349-路由策略与恢复设置版本递增门禁2026-10-28)。
