using System.Text;
using Rh.Cordis;
namespace Demo;

public sealed class Echo : IManagedPlugin, IPluginInstance
{
    public string ManifestJson => """{"id":"demo.echo","version":"2.0.0","provides":[{"id":"echo","version":"1.0.0"}]}""";
    public IPluginInstance Start(Dependencies dependencies) => new Echo();
    public byte[] Call(string service, ReadOnlySpan<byte> input) => Encoding.UTF8.GetBytes("managed:" + Encoding.UTF8.GetString(input));
    public void Dispose() { }
}
