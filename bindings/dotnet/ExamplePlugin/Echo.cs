using System.Buffers.Binary;
using Rh.Cordis;
namespace Demo;

public sealed class Echo : IManagedPlugin, IPluginInstance, IStateHandover
{
    private int score;
    private bool paused = true;
    public string ManifestJson => """{"id":"demo.managed","version":"2.0.0","provides":[{"id":"echo","version":"1.0.0"},{"id":"score","version":"1.0.0"}]}""";
    public IPluginInstance Start(Dependencies dependencies) => new Echo();
    public byte[] Call(string service, ReadOnlySpan<byte> input)
    {
        if (Volatile.Read(ref paused)) throw new InvalidOperationException("Provider paused.");
        if (service == "echo") return [.."managed:"u8, ..input];
        if (service == "score" && input.SequenceEqual("inc"u8)) return Encode(Interlocked.Increment(ref score));
        if (service == "score" && input.SequenceEqual("get"u8)) return Encode(Volatile.Read(ref score));
        throw new ArgumentException("Unknown score command.");
    }
    private static byte[] Encode(int value)
    {
        var bytes = new byte[4];
        BinaryPrimitives.WriteInt32LittleEndian(bytes, value);
        return bytes;
    }
    public byte[] Export() { Volatile.Write(ref paused, true); return Encode(score); }
    public void Import(ReadOnlySpan<byte> state)
    {
        if (state.Length != 4) throw new ArgumentException("Expected a four-byte score.");
        score = BinaryPrimitives.ReadInt32LittleEndian(state);
    }
    public void Resume() => Volatile.Write(ref paused, false);
    public void Dispose() { }
}
