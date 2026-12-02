using Redesk.Core.Ffi;

namespace Redesk.App.Tests;

/// <summary>
/// Test double for the FFI session surface (the seam is only these calls; no protocol is mocked).
/// Records every call as text, never any secret.
/// </summary>
internal sealed class FakeSessionApi : ISessionApi
{
    public List<string> Calls { get; } = [];

    public List<FfiInputEvent> Inputs { get; } = [];

    public List<string> Texts { get; } = [];

    public ulong NextOpenId { get; set; } = 100;

    /// <summary>When set, <see cref="PrepareView"/> completes only when this source is completed.</summary>
    public TaskCompletionSource? AttachGate { get; set; }

    public Exception? AttachError { get; set; }

    public Exception? BindError { get; set; }

    public Exception? SetGrabError { get; set; }

    public Exception? OpenError { get; set; }

    public void Action(ulong session, FfiSessionAction action) => Calls.Add($"action {session} {action}");

    public int PrepareCount { get; private set; }

    public async Task PrepareView(ulong session)
    {
        PrepareCount++;
        if (AttachGate is { } gate)
        {
            await gate.Task;
        }

        if (AttachError is { } error)
        {
            throw error;
        }
    }

    /// <summary>Recorded as "attach" (prepare and bind are one step from the view model's point of view).</summary>
    public void BindPanel(ulong session, ulong panelPtr, uint width, uint height, ushort scalePercent)
    {
        if (BindError is { } error)
        {
            throw error;
        }

        Calls.Add($"attach {session} {panelPtr} {width}x{height}@{scalePercent}");
    }

    public Exception? FocusError { get; set; }

    public void SetFocused(ulong? session)
    {
        if (FocusError is { } error)
        {
            throw error;
        }

        Calls.Add($"focus {session}");
    }

    public void ReleaseFocus(ulong session)
    {
        if (FocusError is { } error)
        {
            throw error;
        }

        Calls.Add($"release-focus {session}");
    }

    public void SetFullscreen(ulong session, bool fullscreen) => Calls.Add($"fullscreen {session} {fullscreen}");

    public void SetMainWindow(ulong hwnd) => Calls.Add("main-window");

    public bool SetUiThread(UiThread ui) => true;

    public bool RunUiJob(ulong token) => false;

    public FfiPresenterStats? PresenterStats(ulong session) => null;

    public void Close(ulong session) => Calls.Add($"close {session}");

    public void CloseAll() => Calls.Add("close-all");

    public void Detach(ulong session) => Calls.Add($"detach {session}");

    public FfiSessionInfo[] List() => [];

    public Task<ulong> Open(string profileId)
    {
        if (OpenError is { } error)
        {
            return Task.FromException<ulong>(error);
        }

        var id = NextOpenId++;
        Calls.Add($"open {profileId} -> {id}");
        return Task.FromResult(id);
    }

    public void Resize(ulong session, uint width, uint height, ushort scalePercent) =>
        Calls.Add($"resize {session} {width}x{height}@{scalePercent}");

    public FfiInputResult SendInput(ulong session, FfiInputEvent @event)
    {
        Inputs.Add(@event);
        return FfiInputResult.Queued;
    }

    public FfiInputResult SendText(ulong session, string text)
    {
        Texts.Add(text);
        return FfiInputResult.Queued;
    }

    public void SetGrab(ulong session, bool grab)
    {
        if (SetGrabError is { } error)
        {
            throw error;
        }

        Calls.Add($"grab {session} {grab}");
    }

    public Task<bool> Shutdown(ulong timeoutMs) => Task.FromResult(true);

    public FfiViewStats? ViewStats(ulong session) => null;
}

/// <summary>Records every prompt answer by kind. Passwords are recorded on purpose so tests can assert what crosses the seam.</summary>
internal sealed class FakePromptApi : IPromptApi
{
    public List<FfiPromptResponse> Responses { get; } = [];

    public List<(string Username, string? Password, string? Domain, bool Save)> Credentials { get; } = [];

    public List<string> Passphrases { get; } = [];

    public List<string[]> KeyboardAnswers { get; } = [];

    /// <summary>Thrown by every Respond* call when set.</summary>
    public Exception? Error { get; set; }

    public ulong PendingCount() => 0;

    public void Respond(ulong session, ulong promptId, FfiPromptResponse response)
    {
        ThrowIfFailing();
        Responses.Add(response);
    }

    public void RespondCredentials(ulong session, ulong promptId, string username, string? password, string? domain, bool save)
    {
        ThrowIfFailing();
        Credentials.Add((username, password, domain, save));
    }

    public void RespondKeyboardInteractive(ulong session, ulong promptId, string[] answers)
    {
        ThrowIfFailing();
        KeyboardAnswers.Add(answers);
    }

    public void RespondPassphrase(ulong session, ulong promptId, string passphrase)
    {
        ThrowIfFailing();
        Passphrases.Add(passphrase);
    }

    private void ThrowIfFailing()
    {
        if (Error is { } error)
        {
            throw error;
        }
    }
}
