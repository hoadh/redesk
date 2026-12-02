using Redesk.App.Services;
using Redesk.Core.Ffi;

namespace Redesk.App.ViewModels;

/// <summary>Coarse connection phase shown by the session view.</summary>
public enum SessionPhase
{
    Connecting,
    Connected,
    Reconnecting,
    Disconnected,
    Closed,
}

/// <summary>Which overlay covers the remote picture.</summary>
public enum SessionOverlay
{
    None,
    Connecting,
    Reconnecting,
    Disconnected,
}

/// <summary>Pointer button bitmask carried in <see cref="FfiInputEvent.Pointer"/> (part of the FFI contract, see docs/reference/ffi-api.md).</summary>
[Flags]
public enum PointerButtons : byte
{
    None = 0,
    Left = 1,
    Right = 2,
    Middle = 4,
    X1 = 8,
    X2 = 16,
}

/// <summary>
/// State and commands of one session tab. No XAML types: it talks to the core only through
/// <see cref="ISessionApi"/> (the generated FFI interface) so tests drive it with a fake.
/// All members run on the UI thread (events arrive through the UI <c>EventPump</c>).
/// <para>
/// Input coordinates are view-local DIPs and keys are raw OS scancodes; the native platform layer
/// maps both (letterbox, DPI, NumLock/Pause) with the layout the presenter draws. Key and text
/// events are never logged.
/// </para>
/// </summary>
public sealed class SessionViewModel : ObservableObject
{
    private readonly ISessionApi _api;
    private readonly Action<string> _log;
    private SessionPhase _phase = SessionPhase.Connecting;
    private string _title;
    private string? _serverTitle;
    private uint _reconnectAttempt;
    private uint _reconnectMaxAttempts;
    private ulong _reconnectDelayMs;
    private string _disconnectMessage = string.Empty;
    private string? _serverMessage;
    private bool _canReconnect;
    private bool _isGrabbed;
    private string? _errorMessage;
    private FfiSize? _remoteSize;
    private bool _closeRaised;
    private bool _attachBroken; // Attach failed (stale tab); do not retry on every resize
    private string? _renderError;

    // View attach state machine (see AttachAsync).
    private AttachState _attach = AttachState.Detached;
    private int _attachEpoch;
    private Func<ulong>? _panelPointer;
    private (uint W, uint H, ushort Scale) _geometry;

    public SessionViewModel(ulong sessionId, string profileId, string title, ISessionApi api, Action<string>? log = null)
    {
        SessionId = sessionId != 0 ? sessionId : throw new ArgumentOutOfRangeException(nameof(sessionId));
        ProfileId = profileId ?? throw new ArgumentNullException(nameof(profileId));
        _title = title ?? throw new ArgumentNullException(nameof(title));
        _api = api ?? throw new ArgumentNullException(nameof(api));
        _log = log ?? (_ => { });
        CloseCommand = new RelayCommand(Close);
        ReconnectCommand = new AsyncRelayCommand(ReconnectAsync, () => CanReconnect, SetError);
        SendCtrlAltDelCommand = new RelayCommand(SendCtrlAltDel, () => Phase == SessionPhase.Connected);
        ToggleGrabCommand = new RelayCommand(ToggleGrab, () => Phase == SessionPhase.Connected);
    }

    private enum AttachState
    {
        Detached,
        Attaching,
        Attached,
    }

    /// <summary>Raised once after <see cref="Close"/>; the host removes the tab.</summary>
    public event EventHandler? Closed;

    /// <summary>Raised after a manual reconnect replaced the session id; the argument is the old id.</summary>
    public event EventHandler<ulong>? SessionIdChanged;

    public ulong SessionId { get; private set; }

    public string ProfileId { get; }

    /// <summary>Tab title: the profile name (server-provided titles are untrusted text, see <see cref="ServerTitleLabeled"/>).</summary>
    public string Title
    {
        get => _title;
        private set => SetField(ref _title, value);
    }

    /// <summary>Window title reported by the server, labeled ("Message from server: ..."); null if none.</summary>
    public string? ServerTitleLabeled
    {
        get => _serverTitle;
        private set => SetField(ref _serverTitle, value);
    }

    public SessionPhase Phase
    {
        get => _phase;
        private set
        {
            if (SetField(ref _phase, value))
            {
                OnPropertyChanged(nameof(Overlay));
                OnPropertyChanged(nameof(AcceptsInput));
                SendCtrlAltDelCommand.RaiseCanExecuteChanged();
                ToggleGrabCommand.RaiseCanExecuteChanged();
            }
        }
    }

    public SessionOverlay Overlay => Phase switch
    {
        SessionPhase.Connecting => SessionOverlay.Connecting,
        SessionPhase.Reconnecting => SessionOverlay.Reconnecting,
        SessionPhase.Disconnected or SessionPhase.Closed => SessionOverlay.Disconnected,
        _ => SessionOverlay.None,
    };

    /// <summary>Keys and pointer are forwarded only while connected.</summary>
    public bool AcceptsInput => Phase == SessionPhase.Connected;

    public uint ReconnectAttempt
    {
        get => _reconnectAttempt;
        private set => SetField(ref _reconnectAttempt, value);
    }

    public uint ReconnectMaxAttempts
    {
        get => _reconnectMaxAttempts;
        private set => SetField(ref _reconnectMaxAttempts, value);
    }

    public ulong ReconnectDelayMs
    {
        get => _reconnectDelayMs;
        private set => SetField(ref _reconnectDelayMs, value);
    }

    /// <summary>Why the session ended, from the core's message key (app text, not server text).</summary>
    public string DisconnectMessage
    {
        get => _disconnectMessage;
        private set => SetField(ref _disconnectMessage, value);
    }

    /// <summary>Server text for the disconnect, already labeled ("Message from server: ..."); null if none.</summary>
    public string? ServerMessage
    {
        get => _serverMessage;
        private set => SetField(ref _serverMessage, value);
    }

    public bool CanReconnect
    {
        get => _canReconnect;
        private set
        {
            if (SetField(ref _canReconnect, value))
            {
                ReconnectCommand.RaiseCanExecuteChanged();
            }
        }
    }

    public bool IsGrabbed
    {
        get => _isGrabbed;
        private set => SetField(ref _isGrabbed, value);
    }

    /// <summary>Remote desktop size reported by the core, if known.</summary>
    public FfiSize? RemoteSize
    {
        get => _remoteSize;
        private set => SetField(ref _remoteSize, value);
    }

    /// <summary>Last failed command (core message text); null when none.</summary>
    public string? ErrorMessage
    {
        get => _errorMessage;
        private set => SetField(ref _errorMessage, value);
    }

    public bool IsAttached => _attach == AttachState.Attached;

    /// <summary>Why the presenter stopped drawing (the session itself keeps running); null while healthy.</summary>
    public string? RenderError
    {
        get => _renderError;
        private set => SetField(ref _renderError, value);
    }

    public RelayCommand CloseCommand { get; }

    public AsyncRelayCommand ReconnectCommand { get; }

    public RelayCommand SendCtrlAltDelCommand { get; }

    public RelayCommand ToggleGrabCommand { get; }

    private bool IsTerminal => Phase is SessionPhase.Disconnected or SessionPhase.Closed;

    /// <summary>Applies a core event; events of other sessions are ignored.</summary>
    public void Handle(FfiEvent e)
    {
        ArgumentNullException.ThrowIfNull(e);
        switch (e)
        {
            case FfiEvent.StateChanged s when s.Session == SessionId:
                ApplyState(s);
                break;
            case FfiEvent.Reconnecting r when r.Session == SessionId && !IsTerminal:
                ReconnectAttempt = r.Attempt;
                ReconnectMaxAttempts = r.MaxAttempts;
                ReconnectDelayMs = r.DelayMs;
                IsGrabbed = false; // keys must not reach a connection that is being replaced
                Phase = SessionPhase.Reconnecting;
                break;
            case FfiEvent.Disconnected d when d.Session == SessionId:
                ApplyDisconnected(d.Reason);
                break;
            case FfiEvent.Cancelled c when c.Session == SessionId:
                ApplyCancelled();
                break;
            case FfiEvent.GrabReleased g when g.Session == SessionId:
                IsGrabbed = false; // the release hotkey fired; the core told the protocol already
                break;
            case FfiEvent.ViewStatusChanged v when v.Session == SessionId:
                RenderError = v.Status is FfiViewStatus.Failed
                    ? "The picture stopped rendering. Switch tabs or reconnect to show it again."
                    : null;
                break;
            default:
                break;
        }
    }

    private void ApplyState(FfiEvent.StateChanged s)
    {
        if (s.Title is { } title)
        {
            ServerTitleLabeled = title.Display;
        }

        if (s.Size is { } size)
        {
            RemoteSize = size;
        }

        if (IsTerminal)
        {
            return; // the terminal critical event is authoritative; a late snapshot must not undo it
        }

        switch (s.State)
        {
            case FfiSessionState.Connected:
                Phase = SessionPhase.Connected;
                break;
            case FfiSessionState.Reconnecting r:
                ReconnectAttempt = r.Attempt;
                ReconnectDelayMs = r.DelayMs;
                Phase = SessionPhase.Reconnecting;
                break;
            case FfiSessionState.Disconnected d:
                ApplyDisconnected(d.Reason);
                break;
            case FfiSessionState.Cancelled:
                ApplyCancelled();
                break;
            default: // Idle, OpeningTunnel, Connecting, TrustCheck, Authenticating
                Phase = SessionPhase.Connecting;
                break;
        }
    }

    private void ApplyDisconnected(FfiDisconnectReason reason)
    {
        if (Phase == SessionPhase.Closed)
        {
            return;
        }

        DisconnectMessage = MessageKeys.Text(reason.MessageKey);
        ServerMessage = reason.ServerText?.Display;
        CanReconnect = reason.Retryable;
        ReleaseGrabAndFocus();
        Phase = SessionPhase.Disconnected;
    }

    private void ApplyCancelled()
    {
        if (Phase == SessionPhase.Closed)
        {
            return;
        }

        DisconnectMessage = MessageKeys.Text("disconnect.user_requested");
        CanReconnect = false;
        ReleaseGrabAndFocus();
        Phase = SessionPhase.Closed;
    }

    /// <summary>
    /// A finished session must not keep the keyboard: the core already drops its native grab and
    /// focus on the terminal event; this repeats it (idempotent) so the UI never relies on that
    /// alone, and clears the toggle.
    /// </summary>
    private void ReleaseGrabAndFocus()
    {
        var wasGrabbed = IsGrabbed;
        IsGrabbed = false;
        if (!wasGrabbed)
        {
            return;
        }

        try
        {
            _api.SetGrab(SessionId, false);
            _api.ReleaseFocus(SessionId);
        }
        catch (UniffiException ex)
        {
            _log($"grab release failed: {ErrorKey(ex)}");
        }
    }

    // ---- view lifecycle ------------------------------------------------------------------

    /// <summary>
    /// Shows the session: <c>PrepareView</c> (async, creates the presenter off the UI thread), then
    /// <c>BindPanel</c> (synchronous, on the UI thread this method continues on). Safe against
    /// races: a <see cref="Detach"/> or reconnect while the prepare is in flight cancels it (the
    /// late result is dropped and the view released); a <see cref="Resize"/> during the prepare is
    /// bound directly. <paramref name="panelPointer"/> is read right before the bind and must
    /// return 0 once the panel is gone, so a stale pointer never reaches the native side.
    /// </summary>
    public async Task AttachAsync(Func<ulong> panelPointer, uint width, uint height, ushort scalePercent)
    {
        ArgumentNullException.ThrowIfNull(panelPointer);
        if (_attach != AttachState.Detached || IsTerminal || _attachBroken)
        {
            return;
        }

        _panelPointer = panelPointer;
        _geometry = ClampGeometry(width, height, scalePercent);
        _attach = AttachState.Attaching;
        var epoch = ++_attachEpoch;
        var id = SessionId;
        try
        {
            await _api.PrepareView(id);
        }
        catch (UniffiException ex)
        {
            // NotFound = stale tab (session slot gone); anything else is reported on the overlay.
            if (epoch == _attachEpoch)
            {
                _attach = AttachState.Detached;
                _attachBroken = true;
            }

            SetError(ex);
            return;
        }

        if (epoch != _attachEpoch)
        {
            // Detached or replaced while preparing: release the late view, unless a newer attach of
            // this same session is now in charge of it (that one must not be unbound).
            if (id != SessionId || _attach == AttachState.Detached)
            {
                SafeDetach(id);
            }

            return;
        }

        var panel = panelPointer();
        if (panel == 0)
        {
            _attach = AttachState.Detached; // the panel unloaded meanwhile
            SafeDetach(id);
            return;
        }

        try
        {
            _api.BindPanel(id, panel, _geometry.W, _geometry.H, _geometry.Scale);
        }
        catch (UniffiException ex)
        {
            _attach = AttachState.Detached;
            _attachBroken = true;
            SafeDetach(id);
            SetError(ex);
            return;
        }

        _attach = AttachState.Attached;
        OnPropertyChanged(nameof(IsAttached));
    }

    /// <summary>Same as the provider overload, for a pointer that stays valid (tests, fixed panels).</summary>
    public Task AttachAsync(ulong panelPointer, uint width, uint height, ushort scalePercent) =>
        AttachAsync(() => panelPointer, width, height, scalePercent);

    /// <summary>View size in physical pixels and display scale in percent; applied immediately when attached.</summary>
    public void Resize(uint width, uint height, ushort scalePercent)
    {
        _geometry = ClampGeometry(width, height, scalePercent);
        if (_attach == AttachState.Attached)
        {
            SafeResize(SessionId, _geometry);
        }
    }

    /// <summary>Unbinds the view (always do this when the tab goes away). Idempotent.</summary>
    public void Detach()
    {
        _attachEpoch++;
        if (_attach == AttachState.Detached)
        {
            return;
        }

        _attach = AttachState.Detached;
        OnPropertyChanged(nameof(IsAttached));
        SafeDetach(SessionId);
    }

    private static (uint W, uint H, ushort Scale) ClampGeometry(uint w, uint h, ushort scale) =>
        (Math.Clamp(w, 1u, 16384u), Math.Clamp(h, 1u, 16384u), (ushort)Math.Clamp((int)scale, 50, 500));

    private void SafeResize(ulong id, (uint W, uint H, ushort Scale) g)
    {
        try
        {
            _api.Resize(id, g.W, g.H, g.Scale);
        }
        catch (UniffiException ex)
        {
            SetError(ex);
        }
    }

    private void SafeDetach(ulong id)
    {
        try
        {
            _api.Detach(id);
        }
        catch (UniffiException ex)
        {
            _log($"detach failed: {ErrorKey(ex)}");
        }
    }

    // ---- input ---------------------------------------------------------------------------

    /// <summary>Forwards a key transition (scancode from the OS, never logged). Dropped unless connected.</summary>
    public FfiInputResult SendKey(ushort scancode, bool extended, bool down) =>
        Send(new FfiInputEvent.Key(scancode, extended, down));

    /// <summary>Pointer position in view-local DIPs plus the pressed-button mask.</summary>
    public FfiInputResult SendPointer(float x, float y, PointerButtons buttons) =>
        float.IsFinite(x) && float.IsFinite(y)
            ? Send(new FfiInputEvent.Pointer(x, y, (byte)buttons))
            : FfiInputResult.Rejected;

    /// <summary>Wheel deltas in WHEEL_DELTA units (120 per notch); positive Dy scrolls up/away from the user.</summary>
    public FfiInputResult SendWheel(short dx, short dy) => Send(new FfiInputEvent.Wheel(dx, dy));

    /// <summary>The view got keyboard focus: this session now owns the keyboard grab and the local clipboard.</summary>
    public void NotifyFocusGained()
    {
        if (Phase != SessionPhase.Closed)
        {
            GuardedFocusCall(() => _api.SetFocused(SessionId));
        }
    }

    /// <summary>The view lost keyboard focus: release held keys and buttons. Forwarded in every live phase.</summary>
    public void NotifyFocusLost()
    {
        if (Phase != SessionPhase.Closed)
        {
            Send(new FfiInputEvent.FocusLost(), requireConnected: false);
            GuardedFocusCall(() => _api.ReleaseFocus(SessionId)); // only clears the focus if this session still owns it
        }
    }

    /// <summary>
    /// The top-level window was deactivated (Alt+Tab, Start menu, another app): the focused element
    /// gets no <c>LostFocus</c> then, so release held keys and buttons on the remote side and give up
    /// the native focus (the keyboard grab and the clipboard follow it and pause). The grab toggle
    /// keeps its value and resumes with <see cref="NotifyWindowActivated"/>.
    /// </summary>
    public void NotifyWindowDeactivated()
    {
        if (Phase != SessionPhase.Closed)
        {
            Send(new FfiInputEvent.FocusLost(), requireConnected: false);
            GuardedFocusCall(() => _api.SetFocused(null));
        }
    }

    /// <summary>The window is active again and this session's view still holds keyboard focus: restore the native focus.</summary>
    public void NotifyWindowActivated() => NotifyFocusGained();

    private void GuardedFocusCall(Action call)
    {
        try
        {
            call();
        }
        catch (UniffiException ex)
        {
            // A focus notification must never take the UI down (a native panic arrives as InternalException).
            _log($"focus call failed: {ErrorKey(ex)}");
        }
    }

    /// <summary>Typed Unicode text (may be a password: never logged). Dropped unless connected.</summary>
    public FfiInputResult SendText(string text)
    {
        ArgumentNullException.ThrowIfNull(text);
        if (!AcceptsInput || text.Length == 0)
        {
            return FfiInputResult.SessionGone;
        }

        try
        {
            return _api.SendText(SessionId, text);
        }
        catch (UniffiException)
        {
            return FfiInputResult.Dropped;
        }
    }

    private FfiInputResult Send(FfiInputEvent e, bool requireConnected = true)
    {
        if (requireConnected && !AcceptsInput)
        {
            return FfiInputResult.SessionGone;
        }

        try
        {
            return _api.SendInput(SessionId, e);
        }
        catch (UniffiException)
        {
            return FfiInputResult.Dropped; // never include the event: it holds key data
        }
    }

    // ---- commands ------------------------------------------------------------------------

    private void SendCtrlAltDel()
    {
        try
        {
            _api.Action(SessionId, FfiSessionAction.SendCtrlAltDel);
        }
        catch (UniffiException ex)
        {
            SetError(ex);
        }
    }

    private void ToggleGrab()
    {
        var next = !IsGrabbed;
        try
        {
            _api.SetGrab(SessionId, next);
            IsGrabbed = next;
        }
        catch (UniffiException ex)
        {
            SetError(ex);
        }
    }

    /// <summary>Ends the session and detaches the view; the host removes the tab. Idempotent.</summary>
    public void Close()
    {
        if (_closeRaised)
        {
            return;
        }

        _closeRaised = true;
        Detach();
        CloseQuietly(SessionId);
        IsGrabbed = false;
        Phase = SessionPhase.Closed;
        Closed?.Invoke(this, EventArgs.Empty);
    }

    private void CloseQuietly(ulong id)
    {
        try
        {
            _api.Close(id);
        }
        catch (UniffiException ex)
        {
            _log($"close failed: {ErrorKey(ex)}");
        }
    }

    /// <summary>Manual reconnect: opens the profile again; the view re-attaches to the new session.</summary>
    private async Task ReconnectAsync()
    {
        if (!CanReconnect || _closeRaised)
        {
            return;
        }

        ErrorMessage = null;
        var rebind = _attach != AttachState.Detached;
        var panelPointer = _panelPointer;
        var geometry = _geometry;
        ulong newId;
        try
        {
            newId = await _api.Open(ProfileId);
        }
        catch (UniffiException ex)
        {
            SetError(ex);
            return;
        }

        if (_closeRaised)
        {
            CloseQuietly(newId); // the tab was closed while opening: do not leak the new session
            return;
        }

        var old = SessionId;
        Detach();
        SessionId = newId;
        _attachBroken = false;
        OnPropertyChanged(nameof(SessionId));
        DisconnectMessage = string.Empty;
        ServerMessage = null;
        ServerTitleLabeled = null;
        CanReconnect = false;
        Phase = SessionPhase.Connecting;
        SessionIdChanged?.Invoke(this, old);
        if (rebind && panelPointer is not null)
        {
            await AttachAsync(panelPointer, geometry.W, geometry.H, geometry.Scale);
        }
    }

    private static string ErrorKey(Exception ex) => MessageKeys.KeyOf(ex) ?? ex.GetType().Name;

    private void SetError(Exception ex)
    {
        ErrorMessage = MessageKeys.Describe(ex);
        _log($"session command failed: {ErrorKey(ex)}");
    }
}
