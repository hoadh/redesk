using Redesk.App.ViewModels;
using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>
/// Turns <c>PromptRaised</c>/<c>PromptClosed</c> events into dialogs, one at a time (a window can
/// show a single ContentDialog). <c>show</c> presents a view model and completes when its dialog is
/// gone; if the user dismissed it without answering, the coordinator sends the cancel answer.
/// UI thread only.
/// </summary>
public sealed class PromptCoordinator(IPromptApi api, Func<PromptViewModel, Task> show, Func<ulong, string?>? sessionTitle = null, Action<string>? log = null)
{
    private readonly IPromptApi _api = api ?? throw new ArgumentNullException(nameof(api));
    private readonly Func<PromptViewModel, Task> _show = show ?? throw new ArgumentNullException(nameof(show));
    private readonly Action<string> _log = log ?? (_ => { });
    private readonly Dictionary<(ulong Session, ulong Prompt), PromptViewModel> _open = [];
    private readonly Queue<PromptViewModel> _queue = new();
    private bool _running;

    public int PendingCount => _open.Count;

    public void Dispatch(FfiEvent e)
    {
        ArgumentNullException.ThrowIfNull(e);
        switch (e)
        {
            case FfiEvent.PromptRaised raised:
                var vm = PromptViewModel.Create(raised, _api);
                vm.SessionTitle = ResolveTitle(vm);
                _open[(raised.Session, raised.PromptId)] = vm;
                _queue.Enqueue(vm);
                _ = RunAsync();
                break;
            case FfiEvent.PromptClosed closed:
                if (_open.TryGetValue((closed.Session, closed.PromptId), out var pending))
                {
                    pending.NotifyPromptClosed();
                }

                break;
            default:
                break;
        }
    }

    /// <summary>
    /// A session registered after its prompt was raised (events can overtake the <c>Open</c> result):
    /// fill in the titles that were unknown, including those of a dialog that is already showing.
    /// </summary>
    public void RefreshSessionTitles()
    {
        foreach (var vm in _open.Values)
        {
            if (!vm.IsClosed)
            {
                vm.SessionTitle = ResolveTitle(vm) ?? vm.SessionTitle;
            }
        }
    }

    private string? ResolveTitle(PromptViewModel vm) => sessionTitle?.Invoke(vm.SessionId);

    /// <summary>App exit: withdraw every open prompt (answers Declined/Reject where the core still waits).</summary>
    public void CancelAll()
    {
        foreach (var vm in _open.Values.ToArray())
        {
            if (!vm.IsClosed)
            {
                vm.CancelCommand.Execute(null);
            }

            vm.NotifyPromptClosed();
        }
    }

    private async Task RunAsync()
    {
        if (_running)
        {
            return;
        }

        _running = true;
        try
        {
            while (_queue.TryDequeue(out var vm))
            {
                await ShowOneAsync(vm);
            }
        }
        finally
        {
            _running = false;
        }
    }

    private async Task ShowOneAsync(PromptViewModel vm)
    {
        try
        {
            if (!vm.IsClosed)
            {
                // Queued prompts wait for earlier dialogs: look the title up now, not at raise time.
                vm.SessionTitle = ResolveTitle(vm) ?? vm.SessionTitle;
                await _show(vm);
                if (!vm.IsClosed)
                {
                    vm.CancelCommand.Execute(null); // dialog dismissed without an answer
                }
            }
        }
#pragma warning disable CA1031 // A failing dialog must not stall the remaining prompts.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            _log($"prompt dialog failed: {ex.GetType().Name}");
            vm.CancelCommand.Execute(null);
        }
        finally
        {
            vm.NotifyPromptClosed();
            _open.Remove((vm.SessionId, vm.PromptId));
        }
    }
}
