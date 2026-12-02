using System.Text;
using Rh.Cordis;
using System.Text.Json;
using var host = new Runtime();
const string manifest = """{"id":"demo.echo","version":"2.0.0","provides":[{"id":"echo","version":"1.0.0"}]}""";
using var entered = new ManualResetEventSlim(); using var release = new ManualResetEventSlim(); using var disposed = new ManualResetEventSlim();
void Check(bool ok) { if (!ok) throw new Exception("Smoke assertion failed"); }
string Call(string id, string value) => Encoding.UTF8.GetString(host.Call(id, Encoding.UTF8.GetBytes(value)));
Check(host.LoadNative(args[0]) == PluginState.Active);
Check(Call("echo", "native") == "native");
Check(host.LoadManaged(args[1], "Demo.Echo", true) == PluginState.Active);
Check(Call("echo", "DLL") == "managed:DLL");
Check(host.Register(manifest, _ => new Service(s => { entered.Set(); if (!release.Wait(TimeSpan.FromSeconds(10))) throw new TimeoutException(); return "old:" + s; }, disposed.Set), true) == PluginState.Active);
var pending = Task.Run(() => Call("echo", "A")); Check(entered.Wait(TimeSpan.FromSeconds(10)));
try
{
    Check(host.Register(manifest, _ => new Service(s => "new:" + s), true) == PluginState.Active);
    Check(Call("echo", "B") == "new:B"); Check(!disposed.IsSet);
    bool rejected = false; try { host.Register(manifest, _ => throw new InvalidOperationException("injected failure"), true); } catch (InvalidOperationException) { rejected = true; }
    Check(rejected); Check(Call("echo", "C") == "new:C");
}
finally { release.Set(); }
Check(await pending == "old:A"); Check(disposed.Wait(TimeSpan.FromSeconds(10)));
const string consumer = """{"id":"consumer","version":"1.0.0","requires":[{"id":"echo","version":"^1"}],"provides":[{"id":"forward","version":"1.0.0"}]}""";
Check(host.Register(consumer, deps => new Service(s => Encoding.UTF8.GetString(deps.Call("echo", Encoding.UTF8.GetBytes(s))))) == PluginState.Active);
Check(Call("forward", "D") == "new:D");
using var diag = JsonDocument.Parse(host.Diagnostics()); Check(diag.RootElement.GetArrayLength() == 2);
host.Unmount("demo.echo"); Check(host.Diagnostics().Contains("Waiting"));
Console.WriteLine("C ABI → C# hot replacement, concurrent request, rollback, dependency dispatch and disposal passed.");
sealed class Service(Func<string, string> call, Action? dispose = null) : IPluginInstance
{
    public byte[] Call(string id, ReadOnlySpan<byte> input) => Encoding.UTF8.GetBytes(call(Encoding.UTF8.GetString(input)));
    public void Dispose() => dispose?.Invoke();
}
