using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

namespace Rh.Cordis;

public enum PluginState { Active, Waiting, Unsupported, Failed }
public sealed class ProviderSwitchingException() : InvalidOperationException("Provider switching; retry the call.");
public interface IPluginInstance : IDisposable { byte[] Call(string service, ReadOnlySpan<byte> input); }

/// Instance-owned handover. Export pauses private writers, Import validates an owned candidate,
/// and Resume starts this generation's private writers or restores them after rollback.
public interface IStateHandover
{
    byte[] Export();
    void Import(ReadOnlySpan<byte> state);
    void Resume();
}

/// Access to dependencies declared by a plugin. Valid during its active instance lifetime.
public sealed unsafe class Dependencies
{
    private readonly object gate = new();
    private HostTable* table;
    private int activeCalls;
    internal Dependencies(HostTable* table) { this.table = table; }
    internal void Close()
    {
        lock (gate)
        {
            table = null;
            while (activeCalls != 0)
            {
                try { Monitor.Wait(gate); }
                catch (ThreadInterruptedException) { } // The borrowed native table still has active users.
            }
        }
    }
    public byte[] Call(string id, ReadOnlySpan<byte> input)
    {
        HostTable* current;
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(table == null, this);
            current = table;
            ++activeCalls;
        }
        try
        {
            var name = Encoding.UTF8.GetBytes(id); using var output = new Output();
            fixed (byte* n = name, d = input)
            {
                int code = current->Invoke(current->Context, new(n, name.Length), new(d, input.Length), &Native.Write, output.Handle);
                if (code == Native.RetrySwitching) throw new ProviderSwitchingException();
                if (code != 0)
                    throw new InvalidOperationException($"Dependency call failed: {id}");
            }
            return output.Bytes;
        }
        finally { lock (gate) { if (--activeCalls == 0 && table == null) Monitor.PulseAll(gate); } }
    }
}

public sealed unsafe partial class Runtime : IDisposable
{
    private readonly HostHandle host;
    private sealed record Instance(IPluginInstance Implementation, Dependencies Inputs);
    private sealed record Factory(Func<Dependencies, IPluginInstance> Create, Action? Retire);
    public Runtime(params string[] capabilities)
    {
        uint version;
        try { version = Native.cordis_host_abi_version(); }
        catch (EntryPointNotFoundException e) { throw new NotSupportedException($"Upgrade the native Cordis bridge to ABI {Native.AbiVersion}.", e); }
        if (version != Native.AbiVersion)
            throw new NotSupportedException($"Rh.Cordis requires host ABI {Native.AbiVersion}.");
        var data = JsonSerializer.SerializeToUtf8Bytes(capabilities);
        fixed (byte* p = data) { Native.Check(Native.cordis_host_new(new(p, data.Length), out var h)); host = new(h); }
    }
    public PluginState LoadNative(string path, bool replace = false)
        => LoadNative(path, replace, null, 0);
    public PluginState SwitchProvider(string oldId, string nativePath, TimeSpan timeout)
        => LoadNative(nativePath, false, RequiredId(oldId), Milliseconds(timeout));
    private PluginState LoadNative(string path, bool replace, string? oldId, uint timeoutMs)
    {
        var b = Encoding.UTF8.GetBytes(Path.GetFullPath(path));
        fixed (byte* p = b) { Native.Check(Native.cordis_plugin_load(new(p, b.Length), out var handle)); return Install(handle, replace, oldId, timeoutMs); }
    }
    public PluginState Register(string manifestJson, Func<Dependencies, IPluginInstance> start, bool replace = false)
        => RegisterFactory(manifestJson, new Factory(start, null), replace, null, 0);
    public PluginState SwitchProvider(string oldId, string manifestJson, Func<Dependencies, IPluginInstance> start, TimeSpan timeout)
        => RegisterFactory(manifestJson, new Factory(start, null), false, RequiredId(oldId), Milliseconds(timeout));
    private static string RequiredId(string oldId) => !string.IsNullOrEmpty(oldId) ? oldId : throw new ArgumentException("Missing old provider ID.", nameof(oldId));
    private static uint Milliseconds(TimeSpan timeout)
    {
        if (timeout < TimeSpan.Zero || timeout.TotalMilliseconds > uint.MaxValue) throw new ArgumentOutOfRangeException(nameof(timeout));
        return (uint)Math.Ceiling(timeout.TotalMilliseconds);
    }
    private PluginState RegisterFactory(string manifestJson, Factory factory, bool replace, string? oldId, uint timeoutMs)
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
                    Version = Native.AbiVersion,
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
        return Install(handle, replace, oldId, timeoutMs);
    }
    private PluginState Install(nint handle, bool replace, string? oldId, uint timeoutMs)
    {
        try
        {
            if (oldId == null) return (PluginState)Native.Check(Native.cordis_install(host, handle, replace ? (byte)1 : (byte)0));
            var id = Encoding.UTF8.GetBytes(oldId);
            fixed (byte* p = id) { return (PluginState)Native.Check(Native.cordis_switch_provider(host, new(p, id.Length), handle, timeoutMs)); }
        }
        finally { Native.cordis_plugin_free(handle); }
    }
    public byte[] Call(string id, ReadOnlySpan<byte> input, string version = "*")
    {
        var name = Encoding.UTF8.GetBytes(id); var req = Encoding.UTF8.GetBytes(version); using var output = new Output();
        fixed (byte* n = name, r = req, d = input) { Native.Check(Native.cordis_call(host, new(n, name.Length), new(r, req.Length), new(d, input.Length), &Native.Write, output.Handle)); }
        return output.Bytes;
    }
    public string Diagnostics() { using var o = new Output(); Native.Check(Native.cordis_diagnostics(host, &Native.Write, o.Handle)); return Encoding.UTF8.GetString(o.Bytes); }
    public PluginState Retry(string id) { var n = Encoding.UTF8.GetBytes(id); fixed (byte* p = n) { return (PluginState)Native.Check(Native.cordis_retry(host, new(p, n.Length))); } }
    public void Unmount(string id) { var n = Encoding.UTF8.GetBytes(id); fixed (byte* p = n) { Native.Check(Native.cordis_unmount(host, new(p, n.Length))); } }
    public void Dispose() => host.Dispose();

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int Start(nint user, HostTable* host, nint* state, HandoverTable* handover)
    {
        Dependencies? deps = null;
        IPluginInstance? implementation = null;
        try
        {
            if (host == null || host->Version != Native.AbiVersion || host->Size < sizeof(HostTable) || state == null || handover == null) return -1;
            deps = new(host); var factory = (Factory)GCHandle.FromIntPtr(user).Target!;
            implementation = factory.Create(deps) ?? throw new InvalidOperationException("Missing plugin instance");
            if (implementation is IStateHandover)
                *handover = new HandoverTable { Export = &ExportState, Import = &ImportState, Resume = &Resume };
            *state = GCHandle.ToIntPtr(GCHandle.Alloc(new Instance(implementation, deps))); return 0;
        }
        catch { try { implementation?.Dispose(); } catch { } deps?.Close(); return -1; }
    }
    private static IStateHandover Handover(nint state) => (IStateHandover)((Instance)GCHandle.FromIntPtr(state).Target!).Implementation;
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int ExportState(nint state, delegate* unmanaged[Cdecl]<nint, Slice, int> write, nint output)
    {
        try { var bytes = Handover(state).Export(); fixed (byte* p = bytes) { return write(output, new(p, bytes.Length)); } }
        catch { return -1; }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int ImportState(nint state, Slice bytes)
    {
        try { Handover(state).Import(bytes.Span); return 0; } catch { return -1; }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static int Resume(nint state)
    {
        try { Handover(state).Resume(); return 0; } catch { return -1; }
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
        catch (ProviderSwitchingException) { return Native.RetrySwitching; }
        catch { return -1; }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static void Stop(nint state)
    {
        try
        {
            var h = GCHandle.FromIntPtr(state);
            try
            {
                var instance = (Instance)h.Target!;
                try { instance.Implementation.Dispose(); }
                finally { instance.Inputs.Close(); }
            }
            finally { h.Free(); }
        }
        catch { }
    }
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static void Release(nint user)
    {
        try
        {
            var h = GCHandle.FromIntPtr(user);
            try { ((Factory)h.Target!).Retire?.Invoke(); }
            finally { h.Free(); }
        }
        catch { }
    }
}
