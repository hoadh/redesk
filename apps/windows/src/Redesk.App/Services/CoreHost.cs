using System.Diagnostics;
using Microsoft.UI.Dispatching;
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
