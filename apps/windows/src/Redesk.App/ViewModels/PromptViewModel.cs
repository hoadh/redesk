using Redesk.App.Services;
using Redesk.Core.Ffi;

namespace Redesk.App.ViewModels;

/// <summary>
/// One pending core prompt (credentials, passphrase, keyboard-interactive, trust, message).
/// Rules: answers go to the core only as method parameters of <see cref="IPromptApi"/>; nothing
/// here logs, formats or stores a response (no ToString override, secrets cleared after submit);
/// server text is exposed only in its labeled form (<c>FfiServerText.Display</c>).
/// Every concrete prompt exposes exactly the commands its kind allows: the changed-key/downgrade
/// prompt (<see cref="TrustBlockedPromptViewModel"/>) has no accept command at all.
/// </summary>
public abstract class PromptViewModel : ObservableObject
{
    private string? _errorMessage;
    private string? _sessionTitle;
    private bool _isClosed;

    protected PromptViewModel(ulong sessionId, ulong promptId, IPromptApi api)
    {
        SessionId = sessionId;
        PromptId = promptId;
        Api = api ?? throw new ArgumentNullException(nameof(api));
        CancelCommand = new RelayCommand(Cancel, () => !IsClosed);
    }

    /// <summary>Raised once when the prompt is answered or withdrawn; the dialog closes.</summary>
    public event EventHandler? Closed;

    public ulong SessionId { get; }

    public ulong PromptId { get; }

    /// <summary>Tab title of the session that asked (resolved by the coordinator when the dialog is shown and when the session registers).</summary>
    public string? SessionTitle
    {
        get => _sessionTitle;
        set => SetField(ref _sessionTitle, value);
    }

    public abstract string Title { get; }

    /// <summary>Failure of the last answer (core message text); the prompt stays open.</summary>
    public string? ErrorMessage
    {
        get => _errorMessage;
        protected set => SetField(ref _errorMessage, value);
    }

    public bool IsClosed
    {
        get => _isClosed;
        private set => SetField(ref _isClosed, value);
    }

    /// <summary>Dismiss without a positive answer (Declined, Reject, or Ack for a message).</summary>
    public RelayCommand CancelCommand { get; }

    protected IPromptApi Api { get; }

    /// <summary>Builds the view model for a raised prompt.</summary>
    public static PromptViewModel Create(FfiEvent.PromptRaised raised, IPromptApi api)
    {
        ArgumentNullException.ThrowIfNull(raised);
        ArgumentNullException.ThrowIfNull(api);
        var (s, p) = (raised.Session, raised.PromptId);
        return raised.Prompt switch
        {
            FfiPrompt.Credentials c => new CredentialsPromptViewModel(s, p, api, c),
            FfiPrompt.Passphrase pp => new PassphrasePromptViewModel(s, p, api, pp),
            FfiPrompt.KeyboardInteractive k => new KeyboardInteractivePromptViewModel(s, p, api, k),
            FfiPrompt.Message m => new MessagePromptViewModel(s, p, api, m),
            FfiPrompt.ConfirmFirstConnect f => new TrustFirstUsePromptViewModel(s, p, api, f.Endpoint, f.Fingerprint, chainValid: true),
            FfiPrompt.Trust { Decision: { Kind: FfiTrustKind.Unknown } d } =>
                new TrustFirstUsePromptViewModel(s, p, api, d.Endpoint, d.Fingerprint, d.ChainValid),
            FfiPrompt.Trust t => new TrustBlockedPromptViewModel(s, p, api, t.Decision),
            _ => new UnsupportedPromptViewModel(s, p, api),
        };
    }

    /// <summary>The core withdrew the prompt (session closed): close without answering.</summary>
    public void NotifyPromptClosed() => Close();

    /// <summary>Answer for the cancel/dismiss path of this kind.</summary>
    protected abstract void SendCancel();

    /// <summary>
    /// Runs an answer call. Success closes the prompt. <c>NotFound</c> (already answered/closed) closes
    /// it too; any other failure keeps it pending and shows the core's message.
    /// </summary>
    protected bool TryRespond(Action respond)
    {
        if (IsClosed)
        {
            return false;
        }

        try
        {
            respond();
        }
        catch (CoreException.NotFound)
        {
            Close();
            return false;
        }
        catch (UniffiException ex)
        {
            ErrorMessage = MessageKeys.Describe(ex);
            return false;
        }

        ErrorMessage = null;
        Close();
        return true;
    }

    protected void Close()
    {
        if (IsClosed)
        {
            return;
        }

        IsClosed = true;
        CancelCommand.RaiseCanExecuteChanged();
        OnClosed();
        Closed?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>Hook for derived classes to wipe their fields when the prompt ends.</summary>
    protected virtual void OnClosed()
    {
    }

    private void Cancel() => SendCancel();
}

/// <summary>Username/password (and optional domain) request.</summary>
public sealed class CredentialsPromptViewModel : PromptViewModel
{
    private string _username;
    private string _password = string.Empty;
    private string _domain = string.Empty;
    private bool _save;

    public CredentialsPromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiPrompt.Credentials prompt)
        : base(sessionId, promptId, api)
    {
        ArgumentNullException.ThrowIfNull(prompt);
        _username = prompt.Username;
        Target = prompt.Host.Length > 0 ? $"{prompt.Host}:{prompt.Port}" : string.Empty;
        AsksPassword = prompt.Fields.Contains(FfiCredentialField.Password);
        AsksDomain = prompt.Fields.Contains(FfiCredentialField.Domain);
        Reason = prompt.Reason;
        SubmitCommand = new RelayCommand(Submit, () => !IsClosed && _username.Length > 0);
    }

    public override string Title => "Sign in";

    /// <summary>The host:port the answer is for (app text from the profile); empty when unknown. Always show it: with several sessions connecting, a password must go to the right server.</summary>
    public string Target { get; }

    public bool AsksPassword { get; }

    public bool AsksDomain { get; }

    public FfiCredentialsReason Reason { get; }

    /// <summary>Explains why the prompt appears.</summary>
    public string ReasonText => Reason switch
    {
        FfiCredentialsReason.Rejected => "The server rejected the previous credentials.",
        FfiCredentialsReason.BindingChanged => "Saved credentials belong to a different host, port or user and were not used.",
        _ => "Enter the credentials for this connection.",
    };

    public string Username
    {
        get => _username;
        set
        {
            if (SetField(ref _username, value ?? string.Empty))
            {
                SubmitCommand.RaiseCanExecuteChanged();
            }
        }
    }

    public string Password
    {
        get => _password;
        set => SetField(ref _password, value ?? string.Empty);
    }

    public string Domain
    {
        get => _domain;
        set => SetField(ref _domain, value ?? string.Empty);
    }

    /// <summary>Store the password in the vault bound to this host, port and user.</summary>
    public bool Save
    {
        get => _save;
        set => SetField(ref _save, value);
    }

    public RelayCommand SubmitCommand { get; }

    protected override void SendCancel() => TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Declined()));

    private void Submit()
    {
        try
        {
            TryRespond(() => Api.RespondCredentials(
                SessionId,
                PromptId,
                _username,
                AsksPassword ? _password : null,
                AsksDomain && _domain.Length > 0 ? _domain : null,
                _save && AsksPassword));
        }
        finally
        {
            Password = string.Empty; // never keep the secret around, even when the answer failed
        }
    }

    protected override void OnClosed() => Password = string.Empty;
}

/// <summary>Key passphrase request.</summary>
public sealed class PassphrasePromptViewModel : PromptViewModel
{
    private string _passphrase = string.Empty;

    public PassphrasePromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiPrompt.Passphrase prompt)
        : base(sessionId, promptId, api)
    {
        ArgumentNullException.ThrowIfNull(prompt);
        KeyLabel = prompt.KeyLabel;
        SubmitCommand = new RelayCommand(Submit, () => !IsClosed);
    }

    public override string Title => "Key passphrase";

    /// <summary>Local key file label chosen by the user (not server text).</summary>
    public string KeyLabel { get; }

    public string Passphrase
    {
        get => _passphrase;
        set => SetField(ref _passphrase, value ?? string.Empty);
    }

    public RelayCommand SubmitCommand { get; }

    protected override void SendCancel() => TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Declined()));

    private void Submit()
    {
        try
        {
            TryRespond(() => Api.RespondPassphrase(SessionId, PromptId, _passphrase));
        }
        finally
        {
            Passphrase = string.Empty;
        }
    }

    protected override void OnClosed() => Passphrase = string.Empty;
}

/// <summary>One keyboard-interactive question. The label is labeled server text; <see cref="Echo"/> decides PasswordBox vs TextBox.</summary>
public sealed class KeyboardInteractiveItemViewModel(string label, bool echo) : ObservableObject
{
    private string _answer = string.Empty;

    /// <summary>Server text with its "Message from server:" label.</summary>
    public string Label { get; } = label;

    /// <summary>The answer may be shown while typing.</summary>
    public bool Echo { get; } = echo;

    public bool IsSecret => !Echo;

    public string Answer
    {
        get => _answer;
        set => SetField(ref _answer, value ?? string.Empty);
    }
}

/// <summary>SSH keyboard-interactive questions (all server text, always labeled).</summary>
public sealed class KeyboardInteractivePromptViewModel : PromptViewModel
{
    public KeyboardInteractivePromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiPrompt.KeyboardInteractive prompt)
        : base(sessionId, promptId, api)
    {
        ArgumentNullException.ThrowIfNull(prompt);
        Instructions = prompt.Instructions.Display;
        Items = [.. prompt.Items.Select(i => new KeyboardInteractiveItemViewModel(i.Text.Display, i.Echo))];
        SubmitCommand = new RelayCommand(Submit, () => !IsClosed);
    }

    public override string Title => "Authentication";

    /// <summary>Labeled server text.</summary>
    public string Instructions { get; }

    public IReadOnlyList<KeyboardInteractiveItemViewModel> Items { get; }

    public RelayCommand SubmitCommand { get; }

    protected override void SendCancel() => TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Declined()));

    private void Submit()
    {
        try
        {
            TryRespond(() => Api.RespondKeyboardInteractive(SessionId, PromptId, [.. Items.Select(i => i.Answer)]));
        }
        finally
        {
            ClearAnswers();
        }
    }

    private void ClearAnswers()
    {
        foreach (var item in Items)
        {
            item.Answer = string.Empty;
        }
    }

    protected override void OnClosed() => ClearAnswers();
}

/// <summary>Informational message from the server; the only answer is an acknowledgement.</summary>
public sealed class MessagePromptViewModel : PromptViewModel
{
    public MessagePromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiPrompt.Message prompt)
        : base(sessionId, promptId, api)
    {
        ArgumentNullException.ThrowIfNull(prompt);
        Text = prompt.Text.Display;
        AcknowledgeCommand = new RelayCommand(Acknowledge, () => !IsClosed);
    }

    public override string Title => "Message";

    /// <summary>Labeled server text.</summary>
    public string Text { get; }

    public RelayCommand AcknowledgeCommand { get; }

    protected override void SendCancel() => Acknowledge();

    private void Acknowledge() => TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Ack()));
}

/// <summary>A prompt kind this build does not know (newer core): the only safe answer is Declined.</summary>
public sealed class UnsupportedPromptViewModel(ulong sessionId, ulong promptId, IPromptApi api) : PromptViewModel(sessionId, promptId, api)
{
    public override string Title => "Unsupported request";

    protected override void SendCancel() => TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Declined()));
}
