# RH Cordis

适用于 Rust 应用和跨语言宿主的插件微内核。默认只构建 `rh-cordis`。C ABI、原生加载器、.NET 适配、签名差分包和热更调度都可分别选用。

| 组件 | 用途 |
| --- | --- |
| [core](core) | 版本化服务、依赖解析、资源清理、代际引用、诊断 |
| [abi](abi/README.md) 与 [native](native) | C99 头文件、Rust 对应布局、可信动态库加载 |
| [bridge](bridge) 与 [bindings/dotnet](bindings/dotnet) | C 可调用的宿主 API、.NET 8 适配器与可卸载的托管插件 |
| [hot](hot) | 宿主选择立即切换、等待安全点或下次启动 |
| [packages](packages) | 按插件和平台独立出包、Ed25519 签名、基于内容哈希选择差分或全量 |
| [验证脚本](scripts/verify.ps1) | Rust 契约测试、真实 C 动态库、C# 并发替换和签名差分热换 |

## 最小接入

在已有的 Rust 项目中添加 Git 依赖，每个消费方可独立选择提交。只用进程内插件时只需要 `rh-cordis`。仓库中的最小示例可直接运行。

```toml
[dependencies]
rh-cordis = { git = "https://github.com/RailgunHamster/rh-cordis.git", tag = "v0.1.0" }
```

```sh
cargo run -p rh-cordis --example minimal
```

每个插件实现 `manifest()` 和 `activate(ctx)`。清单声明插件和服务各自的版本、必需或可选依赖、宿主能力。业务代码通过 `ctx.provide` 交付实现，通过 `ctx.dependency` 获取绑定，通过 `ctx.on_dispose` 登记资源释放。服务的参数、数据结构和持久化格式由定义它的项目维护。

```json
{
  "id": "demo.preview",
  "version": "2.0.0",
  "provides": [{"id": "preview", "version": "1.0.0"}],
  "requires": [{"id": "metadata", "version": "^1", "optional": true}],
  "capabilities": ["desktop"]
}
```

`Runtime::mount` 返回 Active、Waiting、Unsupported 或 Failed。后挂载的提供者可以唤醒消费者；卸载必需依赖会让其消费者回到等待。可选依赖允许缺席。相同服务 ID 默认只接收一个提供者，所有提供者都声明 `multi: true` 时允许并存。版本匹配使用 SemVer。宿主通过 `diagnostics()` 获取清单、状态和最近一次替换错误，按清单可追溯依赖关系。

`Binding` 在调用前解析当前的版本化实现，`Lease<T>` 持有一次已解析的实现。连续处理帧或数据批次时可重复使用同一租约。准备替换时，候选插件先完成激活和类型检查；提交成功后新调用才会取得新版。已经取得租约的调用继续使用旧版。最后一个租约释放后，资源清理按登记的逆序执行。部分初始化失败同样执行清理。插件须主动登记外部资源的清理动作。

## 可选 C# 插件

托管宿主引用 [Rh.Cordis.csproj](bindings/dotnet/Rh.Cordis/Rh.Cordis.csproj)，把当前目标平台的 `cordis_bridge` 动态库放在应用的本机库搜索路径。它通过 C ABI 使用同一 Rust 内核。业务插件可实现 `IManagedPlugin` 和 `IPluginInstance`，由 `LoadManaged` 从独立目录加载。托管宿主会在最后一个旧实例释放后请求卸载该代的 collectible AssemblyLoadContext，实际回收由 .NET GC 完成。Rust 宿主需要托管插件时可由产品引导 .NET 运行时并注册函数表。本仓库的现成托管入口运行在已经启动的 .NET 进程中。

```csharp
using var runtime = new Rh.Cordis.Runtime("desktop");
runtime.LoadManaged(pluginPath, "Demo.Echo");
byte[] response = runtime.Call("echo", "hello"u8);
runtime.LoadManaged(nextPluginPath, "Demo.Echo", replace: true);
```

一个差分包传输一份插件文件。有额外依赖的托管插件需要宿主把依赖交付到相应的插件目录。原生示例和托管示例使用同一服务 ID 与主版本，可在同一进程内互换。

## 独立发布和热更

```sh
cargo build -p rh-cordis-packages --bin cordis-pack
cordis-pack keygen signing.key trusted.pub
cordis-pack build demo.echo win-x64 2.0.0 echo-v2.dll releases/echo/2.0.0 signing.key echo-v1.dll
cordis-pack prepare demo.echo win-x64 releases/echo/2.0.0 store trusted.pub echo-v1.dll
```

将生成的 `cordis-pack` 加到 PATH 或使用 `target/debug/cordis-pack`。密钥由发布者保管，宿主从自己的信任配置获得公钥。每个发布目录有一份签名清单、一份完整文件，以及按基础文件 SHA-256 命名的直达差分。命令行按传入的基线生成差分，默认只保留小于全量 80% 的差分；库调用可设置阈值。客户端先验签并检查目标插件和平台，匹配已装内容的哈希后只取一个差分。基线缺失或差分损坏则取全量。还原后再次校验大小和目标哈希，再原子写入不可变缓存。命中已校验的缓存时只需请求清单和签名。启用 `rh-cordis-packages/http` 后，prepare 也接受 HTTP(S) 发布目录。宿主可自行实现 `Source` 以接入鉴权或其他传输方式。

`rh-cordis-hot/packages` 将已经验证的单插件原生产物接入热更。Live 立即尝试替换；SafePoint 由宿主确认资源已适合切换；NextStart 只在新运行时激活。延期队列保存在内存中；启动时的选择、持久化已知良好版本、允许降级的规则和业务数据迁移交由宿主管理。多个插件组成的发布组需要由宿主协调。

## 验证

```sh
cargo test --workspace --all-features --locked
pwsh -File scripts/verify.ps1
```

完整验证使用 Rust、clang、PowerShell 7 和 .NET 8 或更高版本。脚本生成临时测试密钥，构建两版 C 插件，从签名差分包还原并切换到新版，同时验证旧租约。另一项测试用 C# 替换 C 实现，并在请求执行期间再次替换，检查失败回退和释放顺序。
