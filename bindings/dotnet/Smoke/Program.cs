using System.Buffers.Binary;
using System.Text;
using System.Text.Json;
using Rh.Cordis;

static void Check(bool value, string detail)
{
    if (!value) throw new Exception(detail);
}
static void Reject(Action operation)
{
    try { operation(); } catch (InvalidOperationException) { return; }
    throw new Exception("Expected the operation to fail.");
}
static int Score(byte[] value)
{
    Check(value.Length == 4, "Invalid score wire length");
    return BinaryPrimitives.ReadInt32LittleEndian(value);
}
static string Manifest(string id) => $$"""{"id":"{{id}}","version":"2.0.0","provides":[{"id":"echo","version":"1.0.0"},{"id":"score","version":"1.0.0"}]}""";
var wait = TimeSpan.FromSeconds(10);
using var host = new Runtime();
string Echo() => Encoding.UTF8.GetString(host.Call("echo", "ping"u8));
Check(host.LoadNative(args[0]) == PluginState.Active, "C mount");
const string consumer = """{"id":"consumer","version":"1.0.0","requires":[{"id":"score","version":"^1"}],"provides":[{"id":"forward","version":"1.0.0"}]}""";
Check(host.Register(consumer, deps => new Forward(deps)) == PluginState.Active, "binding consumer");
int ForwardScore(string op) => Score(host.Call("forward", Encoding.ASCII.GetBytes(op)));
Check(Echo() == "ping" && ForwardScore("get") == 7 && ForwardScore("inc") == 8, "C score 7 to 8");
byte[] binary = [0, 0x80, 0xff, 0x41];
Check(host.Call("echo", binary).AsSpan().SequenceEqual(binary), "C echo transports arbitrary bytes");

Check(host.SwitchProvider("demo.echo", args[1], "Demo.Echo", wait) == PluginState.Active, "C to managed DLL");
Check(Echo() == "managed:ping" && ForwardScore("get") == 8, "managed DLL imported C score through cached dependency");
byte[] prefixed = [.."managed:"u8, ..binary];
Check(host.Call("echo", binary).AsSpan().SequenceEqual(prefixed), "managed echo preserves the binary payload");
Reject(() => host.SwitchProvider("demo.managed", Manifest("broken"), _ => new Counter(rejectImport: true), wait));
Check(Echo() == "managed:ping" && ForwardScore("get") == 8, "managed DLL resumed after candidate import failure");
Check(host.SwitchProvider("demo.managed", args[0], wait) == PluginState.Active, "managed DLL to C");
Check(Echo() == "ping" && ForwardScore("get") == 8, "C imported managed DLL score");
Check(host.Call("echo", binary).AsSpan().SequenceEqual(binary), "binary echo after returning to C");
Reject(() => host.SwitchProvider("demo.echo", Manifest("broken"), _ => new Counter(rejectImport: true), wait));
Check(ForwardScore("get") == 8, "C resumed after import failure");
Reject(() => host.SwitchProvider("demo.echo", Manifest("broken"), _ => new Counter(rejectResume: true), wait));
Check(ForwardScore("get") == 8, "C resumed after candidate activation failure");
Reject(() => host.SwitchProvider("demo.echo", Manifest("stateless"), _ => new Forward(null), wait));
Check(ForwardScore("get") == 8, "stateful to stateless mismatch must preserve provider");
Check(host.LoadNative(args[0], replace: true) == PluginState.Active && ForwardScore("get") == 8, "same-ID C replacement");

using var entered = new ManualResetEventSlim();
using var release = new ManualResetEventSlim();
using var disposed = new ManualResetEventSlim();
using var draining = new Runtime();
var old = new Counter(entered, release, disposed);
Check(draining.Register(Manifest("old"), _ => old) == PluginState.Active, "managed counter mount");
Check(draining.Register(consumer, deps => new Forward(deps)) == PluginState.Active, "drain observer");
var increment = Task.Run(() => Score(draining.Call("score", "inc"u8)));
Check(entered.Wait(wait), "admitted writer");
try
{
    Reject(() => draining.SwitchProvider("old", Manifest("timedout"), _ => new Counter(), TimeSpan.FromMilliseconds(20)));
    Check(!disposed.IsSet && old.Exports == 0, "drain timeout must preserve the old instance");
    var swap = Task.Run(() => draining.SwitchProvider("old", Manifest("new"), _ => new Counter(), wait));
    Check(SpinWait.SpinUntil(() => {
        try { draining.Call("forward", "get"u8); return false; }
        catch (ProviderSwitchingException) { return true; }
    }, wait), "new requests must be refused while the admitted call drains");
    Check(!disposed.IsSet && old.Exports == 0, "export started before old write returned");
    release.Set();
    Check(await increment == 8 && await swap == PluginState.Active, "drained write or switch failed");
    Check(disposed.Wait(wait) && old.Exports == 1, "old counter did not retire");
}
finally { release.Set(); }
Check(Score(draining.Call("score", "get"u8)) == 8, "first request on replacement must see final write");
Reject(() => draining.Register(Manifest("new"), _ => throw new Exception("rejected start"), replace: true));
Check(Score(draining.Call("score", "get"u8)) == 8, "same-ID start rollback");
using var recovery = new Runtime();
var source = new Counter();
int starts = 0;
Check(recovery.Register(Manifest("persist"), _ => { starts++; return source; }) == PluginState.Active, "recoverable source mount");
Check(Score(recovery.Call("score", "inc"u8)) == 8, "write before failed rollback");
source.FailNextResume = true;
Reject(() => recovery.SwitchProvider("persist", Manifest("broken"), _ => new Counter(rejectImport: true), wait));
Reject(() => recovery.Call("score", "get"u8));
Check(recovery.Diagnostics().Contains("Failed"), "failed source resume must quarantine the provider");
Check(recovery.Retry("persist") == PluginState.Active && starts == 1 && Score(recovery.Call("score", "get"u8)) == 8,
    "Retry must resume the original instance with its score intact");
using var diag = JsonDocument.Parse(host.Diagnostics());
Check(diag.RootElement.GetArrayLength() == 2, "only active provider and its consumer should remain");
host.Unmount("demo.echo");
Check(host.Diagnostics().Contains("Waiting"), "consumer should wait after unmount");
Console.WriteLine("C ABI 2: C -> managed DLL -> C carried score 8; import failure resumed both; drain, timeout, rollback and recovery of the original failed instance passed.");

sealed class Forward(Dependencies? deps) : IPluginInstance
{
    public byte[] Call(string service, ReadOnlySpan<byte> input) => deps!.Call("score", input);
    public void Dispose() { }
}
sealed class Counter(ManualResetEventSlim? entered = null, ManualResetEventSlim? release = null,
    ManualResetEventSlim? disposed = null, bool rejectImport = false, bool rejectResume = false) : IPluginInstance, IStateHandover
{
    private int score = 7;
    private int exports;
    private bool paused = true;
    internal bool FailNextResume { get; set; }
    internal int Exports => Volatile.Read(ref exports);
    private static byte[] Encode(int value) { var b = new byte[4]; BinaryPrimitives.WriteInt32LittleEndian(b, value); return b; }
    public byte[] Call(string service, ReadOnlySpan<byte> input)
    {
        if (Volatile.Read(ref paused)) throw new InvalidOperationException("Provider paused.");
        if (service == "echo") return input.ToArray();
        if (input.SequenceEqual("inc"u8))
        {
            entered?.Set();
            if (release != null && !release.Wait(TimeSpan.FromSeconds(30))) throw new TimeoutException();
            return Encode(Interlocked.Increment(ref score));
        }
        return Encode(Volatile.Read(ref score));
    }
    public byte[] Export() { Volatile.Write(ref paused, true); Interlocked.Increment(ref exports); return Encode(score); }
    public void Import(ReadOnlySpan<byte> b)
    {
        if (rejectImport || b.Length != 4) throw new InvalidDataException();
        score = BinaryPrimitives.ReadInt32LittleEndian(b);
    }
    public void Resume()
    {
        if (rejectResume || FailNextResume)
        {
            FailNextResume = false;
            throw new InvalidOperationException("Cannot start private writer.");
        }
        Volatile.Write(ref paused, false);
    }
    public void Dispose() => disposed?.Set();
}
