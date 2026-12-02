using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

namespace Rh.Cordis;

public enum PluginState { Active, Waiting, Unsupported, Failed }
public interface IPluginInstance : IDisposable { byte[] Call(string service, ReadOnlySpan<byte> input); }

/// Access to dependencies declared by a plugin. Valid during its active instance lifetime.
public sealed unsafe class Dependencies
{
    private readonly object gate = new();
    private HostTable* table;
    internal Dependencies(HostTable* table) { this.table = table; }
    internal void Close() { lock (gate) { table = null; } }
    public byte[] Call(string id, ReadOnlySpan<byte> input)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(table == null, this);
            var name = Encoding.UTF8.GetBytes(id); using var output = new Output();
            fixed (byte* n = name, d = input)
            {
                if (table->Invoke(table->Context, new(n, name.Length), new(d, input.Length), &Native.Write, output.Handle) != 0)
                    throw new InvalidOperationException($"Dependency call failed: {id}");
            }
            return output.Bytes;
        }
    }
}

public sealed unsafe partial class Runtime : IDisposable
{
    private readonly HostHandle host;
    private sealed record Instance(IPluginInstance Implementation, Dependencies Inputs);
    private sealed record Factory(Func<Dependencies, IPluginInstance> Create, Action? Retire);
    public Runtime(params string[] capabilities)
    {
        var data = JsonSerializer.SerializeToUtf8Bytes(capabilities);
        fixed (byte* p = data) { Native.Check(Native.cordis_host_new(new(p, data.Length), out var h)); host = new(h); }
    }
    public PluginState LoadNative(string path, bool replace = false)
    {
        var b = Encoding.UTF8.GetBytes(Path.GetFullPath(path));
        fixed (byte* p = b) { Native.Check(Native.cordis_plugin_load(new(p, b.Length), out var handle)); return Install(handle, replace); }
    }
    public PluginState Register(string manifestJson, Func<Dependencies, IPluginInstance> start, bool replace = false)
        => RegisterFactory(manifestJson, new Factory(start, null), replace);
    private PluginState RegisterFactory(string manifestJson, Factory factory, bool replace)
    {
        byte[] m = Encoding.UTF8.GetBytes(manifestJson);
        var owner = GCHandle.Alloc(factory);
        nint handle;
        try
        {
            fixed (byte* p = m)
            {
                var table = new PluginTable
                {
                    Version = 1,
                    Size = (uint)sizeof(PluginTable),
                    Manifest = new(p, m.Length),
                    User = GCHandle.ToIntPtr(owner),
                    Start = &Start,
                    Call = &CallPlugin,
                    Stop = &Stop,
                    Release = &Release
                };
                Native.Check(Native.cordis_plugin_adopt(&table, out handle));
            }
        }
        catch { owner.Free(); factory.Retire?.Invoke(); throw; }
        return Install(handle, replace);
    }
    private PluginState Install(nint handle, bool replace)
    {
        try { return (PluginState)Native.Check(Native.cordis_install(host, handle, replace ? (byte)1 : (byte)0)); }
        finally { Native.cordis_plugin_free(handle); }
    }
    public byte[] Call(string id, ReadOnlySpan<byte> input, string version = "*")
    {
        var name = Encoding.UTF8.GetBytes(id); var req = Encoding.UTF8.GetBytes(version); using var output = new Output();
        fixed (byte* n = name, r = req, d = input) { Native.Check(Native.cordis_call(host, new(n, name.Length), new(r, req.Length), new(d, input.Length), &Native.Write, output.Handle)); }
        return output.Bytes;
    }
    public string Diagnostics() { using var o = new Output(); Native.Check(Native.cordis_diagnostics(host, &Native.Write, o.Handle)); return Encoding.UTF8.GetString(o.Bytes); }
    public void Unmount(string id) { var n = Encoding.UTF8.GetBytes(id); fixed (byte* p = n) { Native.Check(Native.cordis_unmount(host, new(p, n.Length))); } }
    public void Dispose() => host.Dispose();

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int Start(nint user, HostTable* host, nint* state)
    {
        Dependencies? deps = null;
        try
        {
            deps = new(host); var factory = (Factory)GCHandle.FromIntPtr(user).Target!;
            var implementation = factory.Create(deps) ?? throw new InvalidOperationException("Missing plugin instance");
            *state = GCHandle.ToIntPtr(GCHandle.Alloc(new Instance(implementation, deps))); return 0;
        }
        catch { deps?.Close(); return -1; }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int CallPlugin(nint state, Slice service, Slice b, delegate* unmanaged[Cdecl]<nint, Slice, int> write, nint output)
    {
        try
        {
            var instance = (Instance)GCHandle.FromIntPtr(state).Target!;
            var result = instance.Implementation.Call(Encoding.UTF8.GetString(service.Span), b.Span);
            fixed (byte* p = result) { return write(output, new(p, result.Length)); }
        }
        catch { return -1; }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static void Stop(nint state)
    {
        var h = GCHandle.FromIntPtr(state); var instance = (Instance)h.Target!;
        try { instance.Implementation.Dispose(); } catch { } finally { instance.Inputs.Close(); h.Free(); }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static void Release(nint user)
    {
        var h = GCHandle.FromIntPtr(user);
        try { ((Factory)h.Target!).Retire?.Invoke(); } catch { } finally { h.Free(); }
    }
}
