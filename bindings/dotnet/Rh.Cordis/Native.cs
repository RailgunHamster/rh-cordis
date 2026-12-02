using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace Rh.Cordis;

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct Slice
{
    public byte* Data;
    public nuint Length;
    public Slice(byte* data, int len) { Data = data; Length = checked((nuint)len); }
    public readonly ReadOnlySpan<byte> Span => new(Data, checked((int)Length));
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct HostTable
{
    public uint Version, Size;
    public nint Context;
    public delegate* unmanaged[Cdecl]<nint, Slice, Slice, delegate* unmanaged[Cdecl]<nint, Slice, int>, nint, int> Invoke;
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct HandoverTable
{
    public delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, Slice, int>, nint, int> Export;
    public delegate* unmanaged[Cdecl]<nint, Slice, int> Import;
    public delegate* unmanaged[Cdecl]<nint, int> Resume;
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct PluginTable
{
    public uint Version, Size;
    public Slice Manifest;
    public nint User;
    public delegate* unmanaged[Cdecl]<nint, HostTable*, nint*, HandoverTable*, int> Start;
    public delegate* unmanaged[Cdecl]<nint, Slice, Slice, delegate* unmanaged[Cdecl]<nint, Slice, int>, nint, int> Call;
    public delegate* unmanaged[Cdecl]<nint, void> Stop, Release;
}

internal sealed class HostHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    public HostHandle(nint p) : base(true) { SetHandle(p); }
    protected override bool ReleaseHandle() { Native.cordis_host_free(handle); return true; }
}

internal static unsafe class Native
{
    internal const uint AbiVersion = 2;
    internal const int RetrySwitching = -2;
    private const string Lib = "cordis_bridge";
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern uint cordis_host_abi_version();
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_host_new(Slice caps, out nint host);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern void cordis_host_free(nint host);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_plugin_adopt(PluginTable* t, out nint handle);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_plugin_load(Slice path, out nint handle);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern void cordis_plugin_free(nint p);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_install(HostHandle h, nint p, byte replace);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_switch_provider(HostHandle h, Slice oldId, nint candidate, uint timeoutMs);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_unmount(HostHandle h, Slice id);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_retry(HostHandle h, Slice id);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_call(HostHandle h, Slice id, Slice req, Slice data, delegate* unmanaged[Cdecl]<nint, Slice, int> write, nint context);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_diagnostics(HostHandle h, delegate* unmanaged[Cdecl]<nint, Slice, int> write, nint context);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int cordis_error(delegate* unmanaged[Cdecl]<nint, Slice, int> write, nint context);

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    internal static int Write(nint handle, Slice s)
    {
        try { ((MemoryStream)GCHandle.FromIntPtr(handle).Target!).Write(s.Span); return 0; }
        catch { return -1; }
    }
    internal static int Check(int code)
    {
        if (code >= 0) return code;
        if (code == RetrySwitching) throw new ProviderSwitchingException();
        using var output = new Output(); cordis_error(&Write, output.Handle);
        throw new InvalidOperationException(Encoding.UTF8.GetString(output.Bytes));
    }
}

internal sealed class Output : IDisposable
{
    private readonly MemoryStream stream = new();
    private GCHandle reference;
    internal Output() { reference = GCHandle.Alloc(stream); }
    internal nint Handle => GCHandle.ToIntPtr(reference);
    internal byte[] Bytes => stream.ToArray();
    public void Dispose() { reference.Free(); stream.Dispose(); }
}
