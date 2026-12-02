using Redesk.Core.Ffi;

namespace Redesk.App.ViewModels;

/// <summary>Shared display data of a trust prompt.</summary>
public abstract class TrustPromptViewModelBase : PromptViewModel
{
    protected TrustPromptViewModelBase(ulong sessionId, ulong promptId, IPromptApi api, FfiTrustEndpoint endpoint)
        : base(sessionId, promptId, api)
    {
        ArgumentNullException.ThrowIfNull(endpoint);
        Endpoint = $"{endpoint.Host}:{endpoint.Port} ({endpoint.Protocol.ToString().ToUpperInvariant()})";
    }

    public string Endpoint { get; }

    /// <summary>Reject: the connection attempt ends.</summary>
    protected override void SendCancel() =>
        TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Reject)));

    protected static string FormatFingerprint(FfiFingerprint? f) => f?.Display ?? "not available";

    protected static string FormatSecurity(FfiSecurityLevel? s) => s is null ? "unknown" : s.Label;
}

/// <summary>
/// Never-seen host (valid chain: one-time confirmation) or an unpinned certificate that does not
/// chain to a trusted root. Accept pins the fingerprint; Reject ends the attempt.
/// </summary>
public sealed class TrustFirstUsePromptViewModel : TrustPromptViewModelBase
{
    public TrustFirstUsePromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiTrustEndpoint endpoint, FfiFingerprint? fingerprint, bool? chainValid)
        : base(sessionId, promptId, api, endpoint)
    {
        Fingerprint = FormatFingerprint(fingerprint);
        ChainNotice = chainValid == false
            ? "The certificate does not chain to a trusted root. Only accept it if you can confirm the fingerprint below with the owner of this computer."
            : "You have not connected to this computer before. Confirm that the fingerprint below is the one you expect.";
        AcceptCommand = new RelayCommand(Accept, () => !IsClosed);
    }

    public override string Title => "Trust this computer?";

    public string Fingerprint { get; }

    public string ChainNotice { get; }

    /// <summary>Pins the fingerprint and continues.</summary>
    public RelayCommand AcceptCommand { get; }

    private void Accept() =>
        TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Accept)));
}

/// <summary>
/// Changed host key/certificate or a security downgrade. This is a possible attack, so there is
/// deliberately <b>no accept command</b>: the only ways forward are <see cref="CancelCommand"/>
/// (Reject) and a two-step <see cref="ReplaceCommand"/> that stays disabled until
/// <see cref="ConfirmedOutOfBand"/> is ticked. The core independently refuses Accept for these prompts.
/// </summary>
public sealed class TrustBlockedPromptViewModel : TrustPromptViewModelBase
{
    private bool _confirmedOutOfBand;

    public TrustBlockedPromptViewModel(ulong sessionId, ulong promptId, IPromptApi api, FfiTrustDecisionInfo decision)
        : base(sessionId, promptId, api, (decision ?? throw new ArgumentNullException(nameof(decision))).Endpoint)
    {
        IsDowngrade = decision.Kind == FfiTrustKind.Downgrade;
        OldFingerprint = FormatFingerprint(decision.OldFingerprint);
        NewFingerprint = FormatFingerprint(decision.Fingerprint);
        StoredSecurity = FormatSecurity(decision.StoredSecurity);
        NegotiatedSecurity = FormatSecurity(decision.NegotiatedSecurity);
        ReplaceCommand = new RelayCommand(Replace, () => !IsClosed && ConfirmedOutOfBand);
    }

    public override string Title => IsDowngrade ? "Weaker security than before" : "The identity of this computer changed";

    public bool IsDowngrade { get; }

    public string Warning => IsDowngrade
        ? "This computer now offers weaker security than when you last connected. This can mean someone is intercepting the connection."
        : "The identity of this computer is different from the one you trusted before. This can mean someone is intercepting the connection.";

    public string OldFingerprint { get; }

    public string NewFingerprint { get; }

    public string StoredSecurity { get; }

    public string NegotiatedSecurity { get; }

    /// <summary>Step 1 of replacing the trusted identity: the user verified the new fingerprint through another channel.</summary>
    public bool ConfirmedOutOfBand
    {
        get => _confirmedOutOfBand;
        set
        {
            if (SetField(ref _confirmedOutOfBand, value))
            {
                ReplaceCommand.RaiseCanExecuteChanged();
            }
        }
    }

    /// <summary>Step 2: replaces the trusted identity. Disabled until <see cref="ConfirmedOutOfBand"/> is set.</summary>
    public RelayCommand ReplaceCommand { get; }

    private void Replace() =>
        TryRespond(() => Api.Respond(SessionId, PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Replace)));
}
