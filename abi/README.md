# Cordis C ABI 2

自 Cordis 0.1.1 起，C ABI 2 插件导出 `cordis_plugin_v2`。宿主 SDK 可用 `cordis_host_abi_version()` 核对桥接库。插件、宿主与 .NET SDK 一起升级、重新构建。布局以目标架构的 `size_t` 和 cdecl 为准，Rust 声明与头文件一致。[插件头文件](include/cordis.h) · [宿主头文件](../bridge/include/cordis_host.h)

## 实例与调用

宿主先验证描述符的 `abi_version` 与 `struct_size`，再复制函数表、解析 UTF-8 JSON 清单。入口每次提供独立的拥有权。成功登记后，宿主最终调用一次 `release(user)`。静态描述符可将 `release` 置空。登记失败时提供方保有所有权。加载动态库会执行初始化代码，宿主负责选择可信发行者。

`start(user,host,&instance,&handover)` 成功后会收到对 `call(instance,service,input,write,out)` 的并发调用。每次 `host->invoke` 根据清单中声明的依赖解析当前提供者，结果数据由调用方持有。回写可分段进行，空切片可用空指针。借用的输入、writer 与输出上下文仅在调用内有效。本机适配器对每次服务返回和状态导出各设 256 MiB 的上限。

最后一次调用和交接完成后，宿主执行 `stop(instance)`。插件须在 stop 返回前结束自有工作和回调。宿主表在此期间保持有效。start 失败且返回了非空实例时，宿主也会 stop。C++ 与其他语言的异常须在各自的回调边界内处理。

## 有状态交接

`start` 收到由宿主清零的 `CordisHandoverV2`。无状态实例保留三项为空。有状态实例填入完整的 `export_state`、`import_state`、`resume`。宿主复制这三项，插件无需保留表地址。不完整的表会导致本次激活失败并清理实例。

1. 有状态实例在 start 时保持后台写入暂停，由宿主调用 `resume` 首次启用。宿主用 `cordis_switch_provider(runtime,old_id,candidate,timeout_ms)` 显式选择候选。同一 ID 的替换也走同一流程。切换覆盖旧提供者的整组服务。新调用在切换窗口内可收到 `CORDIS_RETRY_SWITCHING`，托管调用对应 `ProviderSwitchingException`。已获准的调用先完成。
2. 旧实例在 `export_state(instance,write,out)` 中暂停会改变待迁移状态的后台写入，写出由插件定义的字节。候选在 `import_state(instance,bytes)` 中检查并导入，成功时返回零，例如先校验格式版本及长度。插件应控制自己在提交前产生的外部副作用。
3. 双方交接能力和状态均兼容时，宿主启用候选并完成发布，随后清理旧实例。若导出已开始且切换未提交，宿主调用旧实例的 `resume(instance)`，包括导出本身失败的情况。resume 应能处理部分暂停，成功时返回零，失败时返回错误。三项回调都须有界；同步回调返回后，宿主才能检测超时并继续清理。

若旧实例在回退时也无法恢复后台写入，宿主将它标记为 Failed 并封闭新调用，原实例和状态继续保留。排除原因后调用 `cordis_retry(runtime,id)` 或托管 `Runtime.Retry(id)`，可在原实例上重试恢复。

.NET 插件可以在 `IPluginInstance` 上实现 `IStateHandover`。宿主的 `Runtime.SwitchProvider` 可选择 C 动态库、可卸载的托管 DLL 或进程内工厂。仓库的 smoke 用有状态 C 插件与托管 DLL 双向交接同一份四字节小端计分。[示例 C 插件](../examples/echo.c) · [托管示例](../bindings/dotnet/ExamplePlugin/Echo.cs)
