using System.Runtime.CompilerServices;
using System.Threading.Channels;
using Redesk.Core.Ffi;

namespace Redesk.Ffi.Tests;

/// <summary>Temp directory that survives a core restart within one test and is removed at the end.</summary>
internal sealed class TempDir : IDisposable
{
    public TempDir() => Path = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "redesk-ffi-" + Guid.NewGuid().ToString("N"));

    public string Path { get; }

    public string Roaming => System.IO.Path.Combine(Path, "roaming");

    public string Local => System.IO.Path.Combine(Path, "local");

    public void Dispose()
    {
        try
        {
            Directory.Delete(Path, recursive: true);
        }
        catch (IOException)
        {
            // Best effort: a scanner may hold a file for a moment; the OS temp cleanup gets it.
        }
        catch (UnauthorizedAccessException)
        {
        }
    }
}

/// <summary>
/// Starts a real <see cref="RedeskCore"/> over a temp directory (in-memory vault) and records every
/// event the Rust delivery thread hands to the listener.
/// </summary>
internal sealed class CoreTestRig : IAsyncDisposable
{
    private static readonly TimeSpan DefaultTimeout = TimeSpan.FromSeconds(20);

    private readonly Channel<FfiEvent> _events;
    private readonly LinkedList<FfiEvent> _backlog = new();
    private readonly Listener _listener;
    private readonly SessionApi _sessions;
    private RedeskCore? _core;

    private CoreTestRig(RedeskCore core, Listener listener, Channel<FfiEvent> events)
    {
        _core = core;
        _sessions = core.Sessions();
        _listener = listener;
        _events = events;
    }

    public RedeskCore Core => _core ?? throw new InvalidOperationException("core wrapper was released");

    /// <summary>
    /// Drops the only strong reference to the <see cref="RedeskCore"/> wrapper (so the GC may
    /// finalize it) and returns a weak reference to watch it. Sub-API objects stay valid.
    /// </summary>
    [MethodImpl(MethodImplOptions.NoInlining)]
    public WeakReference ReleaseCoreWrapper()
    {
        var weak = new WeakReference(_core);
        _core = null;
        return weak;
    }

    /// <summary>Every event in delivery order (also those already consumed with <see cref="WaitFor{T}"/>).</summary>
    public IReadOnlyCollection<FfiEvent> AllEvents => _listener.All.ToArray();

    /// <summary>While set to a non-null gate, the delivery thread blocks inside the listener (UI thread busy).</summary>
    public ManualResetEventSlim? Gate
    {
        get => _listener.Gate;
        set => _listener.Gate = value;
    }

    /// <param name="connectorToml">Registers a loopback connector (diagnostics builds only); null = none.</param>
    public static async Task<CoreTestRig> StartAsync(TempDir dir, string? connectorToml = null)
    {
        var events = Channel.CreateUnbounded<FfiEvent>();
        var listener = new Listener(events.Writer);
        var config = new CoreConfig(
            RoamingDir: dir.Roaming,
            LocalDir: dir.Local,
            UseMemorySecretStore: true,
            InitLogging: false);
#if REDESK_DIAGNOSTICS
        // Diagnostics builds only: in-memory transports + the scripted loopback connector.
        var core = connectorToml is null
            ? await RedeskMethods.StartCore(config, listener)
            : await RedeskMethods.StartTestCore(config, listener);
        if (connectorToml is not null)
        {
            core.RegisterTestConnector(connectorToml);
        }
#else
        if (connectorToml is not null)
        {
            throw new NotSupportedException("the test connector only exists in diagnostics builds");
        }

        var core = await RedeskMethods.StartCore(config, listener);
#endif
        return new CoreTestRig(core, listener, events);
    }

    /// <summary>
    /// Next event for which <paramref name="pick"/> returns non-null. Earlier skipped events are
    /// checked first; events that do not match stay in the backlog for later waits (sessions run
    /// concurrently, so their events interleave in any order).
    /// </summary>
    public async Task<T> WaitFor<T>(Func<FfiEvent, T?> pick, TimeSpan? timeout = null)
        where T : class
    {
        for (var node = _backlog.First; node is not null; node = node.Next)
        {
            if (pick(node.Value) is { } earlier)
            {
                _backlog.Remove(node);
                return earlier;
            }
        }

        using var cts = new CancellationTokenSource(timeout ?? DefaultTimeout);
        try
        {
            while (true)
            {
                var e = await _events.Reader.ReadAsync(cts.Token);
                if (pick(e) is { } found)
                {
                    return found;
                }

                _backlog.AddLast(e);
            }
        }
        catch (OperationCanceledException)
        {
            throw new TimeoutException("event did not arrive in time");
        }
    }

    public Task<FfiEvent.PromptRaised> WaitPrompt(ulong session) =>
        WaitFor(e => e is FfiEvent.PromptRaised p && p.Session == session ? p : null);

    public Task<FfiEvent.StateChanged> WaitState<TState>(ulong session)
        where TState : FfiSessionState =>
        WaitFor(e => e is FfiEvent.StateChanged s && s.Session == session && s.State is TState ? s : null);

    public async ValueTask DisposeAsync()
    {
        Gate?.Set();
        // The orderly path the app takes on exit (graceful close, events flushed).
        await _sessions.Shutdown(10_000);
        _core?.Dispose();
        _events.Writer.TryComplete();
    }

    /// <summary>Saves a profile with username alice and returns its id.</summary>
    public async Task<string> AddProfileAsync(string host, FfiProtocol protocol = FfiProtocol.Rdp)
    {
        var profiles = Core.Profiles();
        var draft = profiles.NewProfile("test " + host, protocol, host) with { Username = "alice" };
        return (await profiles.Save(draft)).Id;
    }

    private sealed class Listener(ChannelWriter<FfiEvent> sink) : EventListener
    {
        private readonly System.Collections.Concurrent.ConcurrentQueue<FfiEvent> _all = new();

        public ManualResetEventSlim? Gate { get; set; }

        public IEnumerable<FfiEvent> All => _all;

        public void OnEvent(FfiEvent @event)
        {
            // Runs on the Rust delivery thread; blocking here is what a busy UI thread would do.
            Gate?.Wait();
            _all.Enqueue(@event);
            sink.TryWrite(@event);
        }
    }
}
