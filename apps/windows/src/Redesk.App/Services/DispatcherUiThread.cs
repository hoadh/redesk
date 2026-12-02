using Microsoft.UI.Dispatching;
using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>
/// The UI thread as the Rust presenter sees it: Rust posts a token from any thread, this enqueues
/// it on the <see cref="DispatcherQueue"/>, and the UI thread calls back <c>RunUiJob(token)</c>.
/// Used to re-bind a swap chain after device loss and to clear the panel of a dropped view.
/// <para>
/// Reference cycle: this object holds the session API (which keeps the core alive) and the core
/// holds this object. The core lets go of it in <c>Shutdown</c>, so call that on exit.
/// </para>
/// </summary>
public sealed class DispatcherUiThread(DispatcherQueue queue, ISessionApi api, Action<string> log) : UiThread
{
    private readonly DispatcherQueue _queue = queue ?? throw new ArgumentNullException(nameof(queue));
    private readonly ISessionApi _api = api ?? throw new ArgumentNullException(nameof(api));
    private readonly Action<string> _log = log ?? throw new ArgumentNullException(nameof(log));

    /// <summary>Runs on a Rust thread: only enqueue. Throws when the queue is gone (app exit); Rust drops the job.</summary>
    public void Post(ulong token)
    {
        var queued = _queue.TryEnqueue(DispatcherQueuePriority.Normal, () =>
        {
            try
            {
                _api.RunUiJob(token);
            }
#pragma warning disable CA1031 // A UI job must never take the dispatcher down.
            catch (Exception ex)
#pragma warning restore CA1031
            {
                _log($"ui job failed: {ex.GetType().Name}");
            }
        });
        if (!queued)
        {
            throw new InvalidOperationException("The UI dispatcher queue is closed.");
        }
    }
}
