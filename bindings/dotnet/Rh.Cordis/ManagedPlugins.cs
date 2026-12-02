using System.Reflection;
using System.Runtime.Loader;
namespace Rh.Cordis;

public interface IManagedPlugin
{
    string ManifestJson { get; }
    IPluginInstance Start(Dependencies dependencies);
}

public sealed unsafe partial class Runtime
{
    /// Load from an immutable path. Each generation owns a collectible context and retires it
    /// after its final call and teardown. Plugin code must release external callbacks and threads.
    public PluginState LoadManaged(string path, string typeName, bool replace = false)
        => LoadManaged(path, typeName, replace, null, 0);
    public PluginState SwitchProvider(string oldId, string managedPath, string typeName, TimeSpan timeout)
        => LoadManaged(managedPath, typeName, false, RequiredId(oldId), Milliseconds(timeout));
    private PluginState LoadManaged(string path, string typeName, bool replace, string? oldId, uint timeoutMs)
    {
        var file = Path.GetFullPath(path);
        var context = new PluginContext(file);
        Factory factory;
        string manifest;
        try
        {
            var type = context.LoadFromAssemblyPath(file).GetType(typeName, throwOnError: true)!;
            var plugin = Activator.CreateInstance(type) as IManagedPlugin
                ?? throw new InvalidOperationException($"Type must implement {nameof(IManagedPlugin)}");
            manifest = plugin.ManifestJson;
            factory = new Factory(plugin.Start, context.Unload);
        }
        catch { context.Unload(); throw; }
        return RegisterFactory(manifest, factory, replace, oldId, timeoutMs);
    }

    private sealed class PluginContext(string entry) : AssemblyLoadContext(isCollectible: true)
    {
        private readonly AssemblyDependencyResolver resolver = new(entry);
        protected override Assembly? Load(AssemblyName name)
        {
            var shared = typeof(IManagedPlugin).Assembly;
            if (AssemblyName.ReferenceMatchesDefinition(shared.GetName(), name)) return shared;
            var path = resolver.ResolveAssemblyToPath(name);
            return path == null ? null : LoadFromAssemblyPath(path);
        }
        protected override nint LoadUnmanagedDll(string name)
        {
            var path = resolver.ResolveUnmanagedDllToPath(name);
            return path == null ? 0 : LoadUnmanagedDllFromPath(path);
        }
    }
}
