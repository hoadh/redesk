using System.Diagnostics;
using Microsoft.UI.Dispatching;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;
using Redesk.Core.Interop;

namespace Redesk.App.Services;

/// <summary>
/// Owns the native core for the app's lifetime: verifies the native dll before any FFI call,
/// and creates <see cref="EventPump{T}"/>s that deliver Rust callbacks on the UI thread through
/// the DispatcherQueue (keeps running while minimized or locked).
/// </summary>
internal static class CoreHost
{
    private static readonly object LogLock = new();
    private static DispatcherQueue? _ui;

    public static NativeLibraryStatus NativeStatus { get; private set; } = NativeLibraryStatus.Missing;

    /// <summary>The running core; null before <see cref="StartCoreAsync"/> succeeded or after a failed start.</summary>
    public static RedeskCore? Core { get; private set; }

    public static SessionRegistry? Sessions { get; private set; }

    public static PromptCoordinator? Prompts { get; private set; }

    /// <summary>Why the native display/OS layer did not start (core still runs, nothing can be drawn); null when healthy.</summary>
    public static string? PlatformDegraded { get; private set; }

    /// <summary>Message for the UI when the core could not start (never contains secrets).</summary>
    public static string? StartError { get; private set; }

    public static bool IsReady => NativeStatus == NativeLibraryStatus.Ok && _ui is not null;

    /// <summary>UI thread, once, before any FFI call. Returns false if the install is broken.</summary>
    public static bool Initialize(DispatcherQueue ui)
    {
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        NativeStatus = NativeLibraryGuard.Verify();
        if (NativeStatus != NativeLibraryStatus.Ok)
        {
            Log($"native core check failed: {NativeStatus}; no FFI calls will be made");
            return false;
        }

        return true;
    }

    /// <summary>
    /// Starts the core with the app's event listener (UI thread, after <see cref="Initialize"/>).
    /// Events flow Rust delivery thread -> <see cref="EventPump{T}"/> -> UI thread -> view models.
    /// </summary>
    public static async Task<bool> StartCoreAsync(Func<PromptViewModel, Task> showPrompt, nint mainWindow)
    {
        ArgumentNullException.ThrowIfNull(showPrompt);
        if (!IsReady)
        {
            return false;
        }

        var pump = CreateUiPump<FfiEvent>(Dispatch, "core event");
        try
        {
            // Default app directories, Credential Manager secrets, file logging on.
            Core = await RedeskMethods.StartCore(new CoreConfig(null, null, false, true), new AppEventListener(pump));
        }
        catch (UniffiException ex)
        {
            return Failed(ex);
        }

        return Wire(Core, showPrompt, mainWindow);
    }

#if REDESK_DIAGNOSTICS
    /// <summary>
    /// Diagnostics builds: starts a core on in-memory transports with a loopback connector (the p05
    /// smoke test). Own directories, memory secret store, no file logging.
    /// </summary>
    public static async Task<bool> StartTestCoreAsync(Func<PromptViewModel, Task> showPrompt, nint mainWindow, string directory, string connectorToml)
    {
        ArgumentNullException.ThrowIfNull(showPrompt);
        if (!IsReady)
        {
            return false;
        }

        var pump = CreateUiPump<FfiEvent>(Dispatch, "core event");
        try
        {
            var config = new CoreConfig(Path.Combine(directory, "roaming"), Path.Combine(directory, "local"), true, false);
            Core = await RedeskMethods.StartTestCore(config, new AppEventListener(pump));
            Core.RegisterTestConnector(connectorToml);
        }
        catch (UniffiException ex)
        {
            return Failed(ex);
        }

        return Wire(Core, showPrompt, mainWindow);
    }
#endif

    private static bool Failed(UniffiException ex)
    {
        StartError = MessageKeys.Describe(ex);
        Log($"core start failed: {MessageKeys.KeyOf(ex) ?? ex.GetType().Name}");
        return false;
    }

    private static bool Wire(RedeskCore core, Func<PromptViewModel, Task> showPrompt, nint mainWindow)
    {
        var sessions = core.Sessions();
        Sessions = new SessionRegistry(sessions, Log);
        var coordinator = new PromptCoordinator(core.Prompts(), showPrompt, Sessions.TitleOf, Log);
        Sessions.Registered += coordinator.RefreshSessionTitles;
        Prompts = coordinator;
        try
        {
            // The presenter posts its UI-thread work through this; the window anchors the keyboard grab.
            sessions.SetUiThread(new DispatcherUiThread(_ui ?? throw new InvalidOperationException("CoreHost.Initialize was not called"), sessions, Log));
            if (mainWindow != 0)
            {
                sessions.SetMainWindow((ulong)mainWindow);
            }
        }
        catch (UniffiException ex)
        {
            Log($"platform wiring failed: {MessageKeys.KeyOf(ex) ?? ex.GetType().Name}");
        }

        Log($"core {core.Version()} started");
        PlatformDegraded = core.PlatformDegraded();
        if (PlatformDegraded is not null)
        {
            Log($"platform layer unavailable, sessions cannot be drawn: {PlatformDegraded}");
        }

        return true;
    }

    /// <summary>
    /// App exit, before the window closes: withdraw prompts, detach views, then ask every session to
    /// disconnect (bounded wait). Returns false if something was still running at the deadline.
    /// </summary>
    public static async Task<bool> ShutdownAsync(TimeSpan timeout)
    {
        var core = Core;
        if (core is null)
        {
            return true;
        }

        Prompts?.CancelAll();
        Sessions?.DetachAll();
        try
        {
            var clean = await core.Shutdown((ulong)timeout.TotalMilliseconds);
            Log(clean ? "core shut down" : "core shutdown timed out");
            return clean;
        }
        catch (UniffiException ex)
        {
            Log($"core shutdown failed: {MessageKeys.KeyOf(ex) ?? ex.GetType().Name}");
            return false;
        }
    }

    private static void Dispatch(FfiEvent e)
    {
        Sessions?.Dispatch(e);
        Prompts?.Dispatch(e);
    }

    /// <summary>Creates a pump whose handler runs on the UI thread.</summary>
    public static EventPump<T> CreateUiPump<T>(Action<T> handler, string name)
    {
        var ui = _ui ?? throw new InvalidOperationException("CoreHost.Initialize was not called");
        return new EventPump<T>(
            schedule: work => ui.TryEnqueue(DispatcherQueuePriority.Normal, () => work()),
            handler: handler,
            onError: ex => Log($"{name} handler failed: {ex}"));
    }

    /// <summary>Callback-safe logging (never throws; never logs secrets).</summary>
    public static void Log(string message)
    {
        try
        {
            var line = $"[redesk] {DateTime.UtcNow:O} {message}";
            Debug.WriteLine(line);
            // Opt-in file log for unattended runs (self-tests, CI). Never contains secrets.
            var file = Environment.GetEnvironmentVariable("REDESK_LOG_FILE");
            if (!string.IsNullOrEmpty(file))
            {
                lock (LogLock)
                {
                    File.AppendAllText(file, line + Environment.NewLine);
                }
            }
        }
#pragma warning disable CA1031 // Logging must never fail the caller (may run on a Rust thread).
        catch
#pragma warning restore CA1031
        {
        }
    }
}
