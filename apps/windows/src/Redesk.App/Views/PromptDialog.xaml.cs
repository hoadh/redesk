using System.Windows.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Redesk.App.ViewModels;

namespace Redesk.App.Views;

/// <summary>
/// Dialog for one core prompt. The buttons come straight from the view model's commands, so a
/// changed-key/downgrade prompt can only offer Cancel and the gated Replace: there is no accept
/// command to bind. Dismissing the dialog without an answer is handled by the coordinator
/// (it sends the cancel answer).
/// </summary>
public sealed partial class PromptDialog : ContentDialog
{
    private readonly ICommand? _primary;

    public PromptDialog(PromptViewModel vm)
    {
        Vm = vm ?? throw new ArgumentNullException(nameof(vm));
        CredentialsVm = vm as CredentialsPromptViewModel;
        PassphraseVm = vm as PassphrasePromptViewModel;
        KeyboardInteractiveVm = vm as KeyboardInteractivePromptViewModel;
        FirstUseVm = vm as TrustFirstUsePromptViewModel;
        BlockedVm = vm as TrustBlockedPromptViewModel;
        MessageVm = vm as MessagePromptViewModel;
        InitializeComponent();

        (_primary, PrimaryButtonText, CloseButtonText) = vm switch
        {
            CredentialsPromptViewModel c => ((ICommand?)c.SubmitCommand, "Sign in", "Cancel"),
            PassphrasePromptViewModel p => (p.SubmitCommand, "OK", "Cancel"),
            KeyboardInteractivePromptViewModel k => (k.SubmitCommand, "OK", "Cancel"),
            TrustFirstUsePromptViewModel t => (t.AcceptCommand, "Trust and continue", "Reject"),
            TrustBlockedPromptViewModel b => (b.ReplaceCommand, "Replace trusted identity", "Cancel"),
            MessagePromptViewModel => (null, string.Empty, "OK"),
            _ => (null, string.Empty, "Close"),
        };

        if (_primary is not null)
        {
            IsPrimaryButtonEnabled = _primary.CanExecute(null);
            _primary.CanExecuteChanged += (_, _) => IsPrimaryButtonEnabled = _primary.CanExecute(null);
            PrimaryButtonClick += OnPrimaryClick;
        }

        vm.Closed += (_, _) => Hide();
        // The session title can arrive after the dialog opened (the Open result races the prompt).
        vm.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(PromptViewModel.SessionTitle))
            {
                SessionLineText.Text = SessionLine;
                SessionLineText.Visibility = HasText(SessionLine);
            }
        };
    }

    public PromptViewModel Vm { get; }

    public CredentialsPromptViewModel? CredentialsVm { get; }

    public PassphrasePromptViewModel? PassphraseVm { get; }

    public KeyboardInteractivePromptViewModel? KeyboardInteractiveVm { get; }

    public TrustFirstUsePromptViewModel? FirstUseVm { get; }

    public TrustBlockedPromptViewModel? BlockedVm { get; }

    public MessagePromptViewModel? MessageVm { get; }

    public Visibility ShowCredentials => Show(CredentialsVm);

    public Visibility ShowPassphrase => Show(PassphraseVm);

    public Visibility ShowKeyboardInteractive => Show(KeyboardInteractiveVm);

    public Visibility ShowFirstUse => Show(FirstUseVm);

    public Visibility ShowBlocked => Show(BlockedVm);

    public Visibility ShowMessage => Show(MessageVm);

    public Visibility ShowDowngradeDetails => BlockedVm is { IsDowngrade: true } ? Visibility.Visible : Visibility.Collapsed;

    public string TargetLine => CredentialsVm is { Target.Length: > 0 } c ? $"Server: {c.Target}" : string.Empty;

    public string SessionLine => string.IsNullOrEmpty(Vm.SessionTitle) ? string.Empty : $"For: {Vm.SessionTitle}";

    public string PassphraseText => PassphraseVm is null ? string.Empty : $"Enter the passphrase for the key \"{PassphraseVm.KeyLabel}\".";

    public string SecurityText => BlockedVm is null ? string.Empty : $"Security before: {BlockedVm.StoredSecurity}. Security offered now: {BlockedVm.NegotiatedSecurity}.";

#pragma warning disable CA1822 // x:Bind function bindings need instance members.
    internal Visibility HasText(string? s) => string.IsNullOrEmpty(s) ? Visibility.Collapsed : Visibility.Visible;
#pragma warning restore CA1822

    private static Visibility Show(object? vm) => vm is null ? Visibility.Collapsed : Visibility.Visible;

    private void OnPrimaryClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        // The view model decides: on success it is closed and the dialog may close,
        // on failure (error text shown) the dialog stays open.
        _primary?.Execute(null);
        args.Cancel = !Vm.IsClosed;
    }
}
