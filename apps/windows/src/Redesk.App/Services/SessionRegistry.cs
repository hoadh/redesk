using Redesk.App.ViewModels;
using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>
/// Opens sessions and routes core events to their <see cref="SessionViewModel"/> by session id.
/// Events can overtake the <c>Open</c> result (both reach the UI thread independently), so events
/// for ids that are not registered yet are buffered (bounded) and replayed on registration.
/// UI thread only.
/// </summary>
public sealed class SessionRegistry(ISessionApi api, Action<string>? log = null)
{
    private const int MaxPendingIds = 32;
    private const int MaxEventsPerId = 64;

    private readonly ISessionApi _api = api ?? throw new ArgumentNullException(nameof(api));
    private readonly Action<string> _log = log ?? (_ => { });
    private readonly Dictionary<ulong, SessionViewModel> _sessions = [];
    private readonly Dictionary<ulong, List<FfiEvent>> _pending = [];
    private readonly Queue<ulong> _pendingOrder = new();
    private readonly HashSet<ulong> _retired = [];

    /// <summary>Raised after a view model was registered or re-keyed (the id of a prompt may now resolve to a title).</summary>
    public event Action? Registered;

    public IReadOnlyCollection<SessionViewModel> Sessions => _sessions.Values;

    /// <summary>Title of a registered session (for prompt dialogs); null if unknown.</summary>
    public string? TitleOf(ulong sessionId) => _sessions.TryGetValue(sessionId, out var vm) ? vm.Title : null;

    /// <summary>Opens <paramref name="profileId"/> and registers the new tab's view model.</summary>
    /// <exception cref="UniffiException">The core refused (unknown profile, no connector, shutting down).</exception>
    public async Task<SessionViewModel> OpenAsync(string profileId, string title)
    {
        var id = await _api.Open(profileId);
        var vm = new SessionViewModel(id, profileId, title, _api, _log);
        Register(vm);
        return vm;
    }

    public void Register(SessionViewModel vm)
    {
        ArgumentNullException.ThrowIfNull(vm);
        _sessions[vm.SessionId] = vm;
        vm.Closed += OnClosed;
        vm.SessionIdChanged += OnSessionIdChanged;
        Replay(vm);
        Registered?.Invoke();
    }

    /// <summary>Routes session state events; prompt events are handled by <see cref="PromptCoordinator"/>.</summary>
    public void Dispatch(FfiEvent e)
    {
        ArgumentNullException.ThrowIfNull(e);
        var id = e switch
        {
            FfiEvent.StateChanged s => s.Session,
            FfiEvent.Reconnecting r => r.Session,
            FfiEvent.Disconnected d => d.Session,
            FfiEvent.Cancelled c => c.Session,
            FfiEvent.GrabReleased g => g.Session,
            FfiEvent.ViewStatusChanged v => v.Session,
            _ => 0UL,
        };
        if (id == 0)
        {
            return;
        }

        if (_sessions.TryGetValue(id, out var vm))
        {
            vm.Handle(e);
        }
        else if (!_retired.Contains(id))
        {
            Buffer(id, e);
        }
    }

    /// <summary>Detaches every view (shutdown order: views detach before the core stops).</summary>
    public void DetachAll()
    {
        foreach (var vm in _sessions.Values.ToArray())
        {
            vm.Detach();
        }
    }

    private void Replay(SessionViewModel vm)
    {
        if (_pending.Remove(vm.SessionId, out var buffered))
        {
            foreach (var e in buffered)
            {
                vm.Handle(e);
            }
        }
    }

    private void Buffer(ulong id, FfiEvent e)
    {
        if (!_pending.TryGetValue(id, out var list))
        {
            if (_pendingOrder.Count >= MaxPendingIds)
            {
                _pending.Remove(_pendingOrder.Dequeue());
            }

            list = [];
            _pending[id] = list;
            _pendingOrder.Enqueue(id);
        }

        if (list.Count < MaxEventsPerId)
        {
            list.Add(e);
        }
    }

    private void OnClosed(object? sender, EventArgs e)
    {
        if (sender is SessionViewModel vm)
        {
            vm.Closed -= OnClosed;
            vm.SessionIdChanged -= OnSessionIdChanged;
            _sessions.Remove(vm.SessionId);
            _retired.Add(vm.SessionId);
        }
    }

    private void OnSessionIdChanged(object? sender, ulong oldId)
    {
        if (sender is not SessionViewModel vm)
        {
            return;
        }

        _sessions.Remove(oldId);
        _retired.Add(oldId);
        _sessions[vm.SessionId] = vm;
        Replay(vm);
        Registered?.Invoke();
    }
}
