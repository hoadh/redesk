using System.Reflection;
using System.Windows.Input;
using Redesk.App.Services;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.App.Tests;

public class PromptViewModelTests
{
    private const ulong Session = 7;
    private const ulong Prompt = 3;

    private static readonly FfiTrustEndpoint Endpoint = new(FfiProtocol.Rdp, "host.example", 3389);
    private static readonly FfiFingerprint OldFp = new("aa", "AA:AA");
    private static readonly FfiFingerprint NewFp = new("bb", "BB:BB");

    private static FfiEvent.PromptRaised Raised(FfiPrompt prompt) => new(Session, Prompt, prompt);

    private static FfiPrompt.Trust BlockedPrompt(FfiTrustKind kind) =>
        new(new FfiTrustDecisionInfo(kind, Endpoint, NewFp, OldFp, null, new FfiSecurityLevel(FfiProtocol.Rdp, 3, "hybrid-ex"), new FfiSecurityLevel(FfiProtocol.Rdp, 1, "tls")));

    // ---- changed key / downgrade: no accept path --------------------------------------------

    [Theory]
    [InlineData(FfiTrustKind.Changed)]
    [InlineData(FfiTrustKind.Downgrade)]
    public void Changed_and_downgrade_prompts_have_no_accept_command(FfiTrustKind kind)
    {
        var vm = PromptViewModel.Create(Raised(BlockedPrompt(kind)), new FakePromptApi());

        var blocked = Assert.IsType<TrustBlockedPromptViewModel>(vm);
        Assert.False(vm is TrustFirstUsePromptViewModel);

        // Structural check: no public member mentions "accept", and the only commands are Cancel and Replace.
        var members = vm.GetType().GetMembers(BindingFlags.Public | BindingFlags.Instance | BindingFlags.FlattenHierarchy);
        Assert.DoesNotContain(members, m => m.Name.Contains("Accept", StringComparison.OrdinalIgnoreCase));
        var commands = vm.GetType().GetProperties(BindingFlags.Public | BindingFlags.Instance)
            .Where(p => typeof(ICommand).IsAssignableFrom(p.PropertyType))
            .Select(p => p.Name)
            .Order()
            .ToArray();
        Assert.Equal(["CancelCommand", "ReplaceCommand"], commands);
        Assert.False(blocked.ReplaceCommand.CanExecute(null));
    }

    [Theory]
    [InlineData(FfiTrustKind.Changed)]
    [InlineData(FfiTrustKind.Downgrade)]
    public void Changed_and_downgrade_never_send_accept_whatever_the_user_does(FfiTrustKind kind)
    {
        var api = new FakePromptApi();
        var vm = (TrustBlockedPromptViewModel)PromptViewModel.Create(Raised(BlockedPrompt(kind)), api);

        vm.ReplaceCommand.Execute(null); // gated: nothing sent
        Assert.Empty(api.Responses);
        Assert.False(vm.IsClosed);

        vm.ConfirmedOutOfBand = true;
        Assert.True(vm.ReplaceCommand.CanExecute(null));
        vm.ReplaceCommand.Execute(null);

        var response = Assert.IsType<FfiPromptResponse.Trust>(Assert.Single(api.Responses));
        Assert.Equal(FfiTrustChoice.Replace, response.Choice);
        Assert.True(vm.IsClosed);
    }

    [Fact]
    public void Blocked_prompt_cancel_rejects_and_unchecking_disarms_replace()
    {
        var api = new FakePromptApi();
        var vm = (TrustBlockedPromptViewModel)PromptViewModel.Create(Raised(BlockedPrompt(FfiTrustKind.Changed)), api);
        vm.ConfirmedOutOfBand = true;
        vm.ConfirmedOutOfBand = false;
        Assert.False(vm.ReplaceCommand.CanExecute(null));

        vm.CancelCommand.Execute(null);

        var response = Assert.IsType<FfiPromptResponse.Trust>(Assert.Single(api.Responses));
        Assert.Equal(FfiTrustChoice.Reject, response.Choice);
        Assert.DoesNotContain(api.Responses, r => r is FfiPromptResponse.Trust { Choice: FfiTrustChoice.Accept });
    }

    [Fact]
    public void Blocked_prompt_shows_both_fingerprints_and_security_levels()
    {
        var vm = (TrustBlockedPromptViewModel)PromptViewModel.Create(Raised(BlockedPrompt(FfiTrustKind.Downgrade)), new FakePromptApi());

        Assert.Equal("AA:AA", vm.OldFingerprint);
        Assert.Equal("BB:BB", vm.NewFingerprint);
        Assert.True(vm.IsDowngrade);
        Assert.Equal("hybrid-ex", vm.StoredSecurity);
        Assert.Equal("tls", vm.NegotiatedSecurity);
    }

    // ---- first-use trust ---------------------------------------------------------------------

    [Fact]
    public void Unknown_trust_accepts_and_rejects()
    {
        var api = new FakePromptApi();
        var prompt = new FfiPrompt.Trust(new FfiTrustDecisionInfo(FfiTrustKind.Unknown, Endpoint, NewFp, null, false, null, null));
        var accept = Assert.IsType<TrustFirstUsePromptViewModel>(PromptViewModel.Create(Raised(prompt), api));
        Assert.Contains("does not chain", accept.ChainNotice, StringComparison.Ordinal);
        accept.AcceptCommand.Execute(null);
        Assert.Equal(FfiTrustChoice.Accept, Assert.IsType<FfiPromptResponse.Trust>(Assert.Single(api.Responses)).Choice);

        var api2 = new FakePromptApi();
        var reject = PromptViewModel.Create(Raised(prompt), api2);
        reject.CancelCommand.Execute(null);
        Assert.Equal(FfiTrustChoice.Reject, Assert.IsType<FfiPromptResponse.Trust>(Assert.Single(api2.Responses)).Choice);
    }

    [Fact]
    public void Confirm_first_connect_is_a_first_use_prompt()
    {
        var vm = PromptViewModel.Create(Raised(new FfiPrompt.ConfirmFirstConnect(Endpoint, NewFp)), new FakePromptApi());

        var firstUse = Assert.IsType<TrustFirstUsePromptViewModel>(vm);
        Assert.Equal("BB:BB", firstUse.Fingerprint);
        Assert.Equal("host.example:3389 (RDP)", firstUse.Endpoint);
    }

    // ---- credentials, passphrase, keyboard-interactive --------------------------------------

    [Fact]
    public void Credentials_submit_sends_values_then_clears_the_password()
    {
        var api = new FakePromptApi();
        var prompt = new FfiPrompt.Credentials("srv.example", 3389, "alice", [FfiCredentialField.Password, FfiCredentialField.Domain], FfiCredentialsReason.Rejected);
        var vm = Assert.IsType<CredentialsPromptViewModel>(PromptViewModel.Create(Raised(prompt), api));
        Assert.Equal("alice", vm.Username);
        vm.Password = "s3cret";
        vm.Domain = "CORP";
        vm.Save = true;
        var changed = new List<string?>();
        vm.PropertyChanged += (_, e) => changed.Add(e.PropertyName);

        vm.SubmitCommand.Execute(null);

        var sent = Assert.Single(api.Credentials);
        Assert.Equal(("alice", "s3cret", "CORP", true), sent);
        Assert.Equal(string.Empty, vm.Password);
        Assert.Contains(nameof(CredentialsPromptViewModel.Password), changed);
        Assert.True(vm.IsClosed);
        Assert.Empty(api.Responses);
    }

    [Fact]
    public void Credentials_without_password_field_sends_null_password_and_never_saves()
    {
        var api = new FakePromptApi();
        var prompt = new FfiPrompt.Credentials("srv.example", 3389, "bob", [], FfiCredentialsReason.Missing);
        var vm = Assert.IsType<CredentialsPromptViewModel>(PromptViewModel.Create(Raised(prompt), api));
        vm.Password = "ignored";
        vm.Save = true;

        vm.SubmitCommand.Execute(null);

        Assert.Equal(("bob", null, null, false), Assert.Single(api.Credentials));
    }

    [Fact]
    public void Credentials_submit_needs_a_user_name()
    {
        var prompt = new FfiPrompt.Credentials("srv.example", 3389, string.Empty, [FfiCredentialField.Password], FfiCredentialsReason.Missing);
        var vm = Assert.IsType<CredentialsPromptViewModel>(PromptViewModel.Create(Raised(prompt), new FakePromptApi()));
        Assert.False(vm.SubmitCommand.CanExecute(null));
        vm.Username = "carol";
        Assert.True(vm.SubmitCommand.CanExecute(null));
    }

    [Fact]
    public void Failed_answer_keeps_prompt_open_shows_error_and_still_clears_password()
    {
        var api = new FakePromptApi { Error = new CoreException.InvalidInput("error.invalid_input", "response", "too long") };
        var prompt = new FfiPrompt.Credentials("srv.example", 3389, "alice", [FfiCredentialField.Password], FfiCredentialsReason.Missing);
        var vm = Assert.IsType<CredentialsPromptViewModel>(PromptViewModel.Create(Raised(prompt), api));
        vm.Password = "pw";

        vm.SubmitCommand.Execute(null);

        Assert.False(vm.IsClosed);
        Assert.Equal("The value is not valid.", vm.ErrorMessage);
        Assert.Equal(string.Empty, vm.Password);
    }

    [Fact]
    public void Answer_to_a_vanished_prompt_just_closes_it()
    {
        var api = new FakePromptApi { Error = new CoreException.NotFound("error.not_found", "prompt") };
        var vm = PromptViewModel.Create(Raised(new FfiPrompt.Message(new FfiServerText("hi", "Message from server: hi", "label"))), api);

        vm.CancelCommand.Execute(null);

        Assert.True(vm.IsClosed);
        Assert.Null(vm.ErrorMessage);
    }

    [Fact]
    public void Passphrase_is_sent_and_cleared_and_cancel_declines()
    {
        var api = new FakePromptApi();
        var vm = Assert.IsType<PassphrasePromptViewModel>(PromptViewModel.Create(Raised(new FfiPrompt.Passphrase("id_ed25519")), api));
        Assert.Equal("id_ed25519", vm.KeyLabel);
        vm.Passphrase = "open sesame";
        vm.SubmitCommand.Execute(null);
        Assert.Equal("open sesame", Assert.Single(api.Passphrases));
        Assert.Equal(string.Empty, vm.Passphrase);

        var api2 = new FakePromptApi();
        PromptViewModel.Create(Raised(new FfiPrompt.Passphrase("k")), api2).CancelCommand.Execute(null);
        Assert.IsType<FfiPromptResponse.Declined>(Assert.Single(api2.Responses));
    }

    [Fact]
    public void Keyboard_interactive_labels_server_text_honors_echo_and_answers_in_order()
    {
        var api = new FakePromptApi();
        var prompt = new FfiPrompt.KeyboardInteractive(
            new FfiServerText("Welcome", "Message from server: Welcome", "k"),
            [
                new FfiKeyboardInteractiveItem(new FfiServerText("Code:", "Message from server: Code:", "k"), Echo: true),
                new FfiKeyboardInteractiveItem(new FfiServerText("Password:", "Message from server: Password:", "k"), Echo: false),
            ]);
        var vm = Assert.IsType<KeyboardInteractivePromptViewModel>(PromptViewModel.Create(Raised(prompt), api));

        Assert.Equal("Message from server: Welcome", vm.Instructions);
        Assert.Equal(["Message from server: Code:", "Message from server: Password:"], vm.Items.Select(i => i.Label));
        Assert.Equal([false, true], vm.Items.Select(i => i.IsSecret));
        vm.Items[0].Answer = "123456";
        vm.Items[1].Answer = "hunter2";

        vm.SubmitCommand.Execute(null);

        Assert.Equal(["123456", "hunter2"], Assert.Single(api.KeyboardAnswers));
        Assert.All(vm.Items, i => Assert.Equal(string.Empty, i.Answer));
    }

    [Fact]
    public void Message_shows_labeled_server_text_and_acknowledges_on_ok_or_dismiss()
    {
        var text = new FfiServerText("Maintenance at noon", "Message from server: Maintenance at noon", "k");
        var api = new FakePromptApi();
        var vm = Assert.IsType<MessagePromptViewModel>(PromptViewModel.Create(Raised(new FfiPrompt.Message(text)), api));
        Assert.Equal("Message from server: Maintenance at noon", vm.Text);
        vm.AcknowledgeCommand.Execute(null);
        Assert.IsType<FfiPromptResponse.Ack>(Assert.Single(api.Responses));

        var api2 = new FakePromptApi();
        PromptViewModel.Create(Raised(new FfiPrompt.Message(text)), api2).CancelCommand.Execute(null);
        Assert.IsType<FfiPromptResponse.Ack>(Assert.Single(api2.Responses));
    }

    // ---- lifecycle and secrecy ---------------------------------------------------------------

    [Fact]
    public void Prompt_closed_event_closes_without_answering()
    {
        var api = new FakePromptApi();
        var vm = PromptViewModel.Create(Raised(new FfiPrompt.Passphrase("k")), api);
        var closed = 0;
        vm.Closed += (_, _) => closed++;

        vm.NotifyPromptClosed();
        vm.NotifyPromptClosed();

        Assert.True(vm.IsClosed);
        Assert.Equal(1, closed);
        Assert.Empty(api.Responses);
        Assert.False(vm.CancelCommand.CanExecute(null));
    }

    [Fact]
    public void Closed_prompt_cannot_answer_again()
    {
        var api = new FakePromptApi();
        var vm = (TrustFirstUsePromptViewModel)PromptViewModel.Create(Raised(new FfiPrompt.ConfirmFirstConnect(Endpoint, NewFp)), api);
        vm.AcceptCommand.Execute(null);
        vm.AcceptCommand.Execute(null);
        vm.CancelCommand.Execute(null);

        Assert.Single(api.Responses);
    }

    [Fact]
    public void View_models_never_render_secrets_through_ToString()
    {
        var prompt = new FfiPrompt.Credentials("srv.example", 3389, "alice", [FfiCredentialField.Password], FfiCredentialsReason.Missing);
        var vm = (CredentialsPromptViewModel)PromptViewModel.Create(Raised(prompt), new FakePromptApi());
        vm.Password = "top-secret";

        Assert.DoesNotContain("top-secret", vm.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Coordinator_shows_prompts_one_at_a_time_and_withdraws_on_prompt_closed()
    {
        var api = new FakePromptApi();
        var shown = new List<ulong>();
        var gates = new Dictionary<ulong, TaskCompletionSource>();
        var coordinator = new PromptCoordinator(api, vm =>
        {
            shown.Add(vm.PromptId);
            var gate = new TaskCompletionSource();
            gates[vm.PromptId] = gate;
            vm.Closed += (_, _) => gate.TrySetResult();
            return gate.Task;
        });

        coordinator.Dispatch(new FfiEvent.PromptRaised(Session, 1, new FfiPrompt.Passphrase("a")));
        coordinator.Dispatch(new FfiEvent.PromptRaised(Session, 2, new FfiPrompt.Passphrase("b")));
        Assert.Equal([1UL], shown); // second waits for the first

        coordinator.Dispatch(new FfiEvent.PromptClosed(Session, 1));
        await gates[1].Task;
        await Task.Yield();
        Assert.Equal([1UL, 2UL], shown);
        Assert.Empty(api.Responses); // withdrawn, not answered

        coordinator.CancelAll();
        Assert.IsType<FfiPromptResponse.Declined>(Assert.Single(api.Responses));
    }

    [Fact]
    public void Credentials_prompt_shows_the_target_host_and_port()
    {
        var known = new FfiPrompt.Credentials("srv.example", 3389, "alice", [FfiCredentialField.Password], FfiCredentialsReason.Missing);
        var unknown = new FfiPrompt.Credentials(string.Empty, 0, "alice", [FfiCredentialField.Password], FfiCredentialsReason.Missing);

        Assert.Equal("srv.example:3389", ((CredentialsPromptViewModel)PromptViewModel.Create(Raised(known), new FakePromptApi())).Target);
        Assert.Equal(string.Empty, ((CredentialsPromptViewModel)PromptViewModel.Create(Raised(unknown), new FakePromptApi())).Target);
    }

    [Fact]
    public async Task Coordinator_resolves_the_session_title_when_the_dialog_is_shown_and_when_the_session_registers()
    {
        var titles = new Dictionary<ulong, string>();
        var seenAtShow = new List<string?>();
        var gate = new TaskCompletionSource();
        PromptViewModel? shownVm = null;
        var coordinator = new PromptCoordinator(
            new FakePromptApi(),
            vm =>
            {
                seenAtShow.Add(vm.SessionTitle);
                shownVm = vm;
                return gate.Task;
            },
            id => titles.GetValueOrDefault(id));

        // The prompt overtakes the Open result: nothing known yet.
        coordinator.Dispatch(new FfiEvent.PromptRaised(Session, 1, new FfiPrompt.Passphrase("a")));
        Assert.Null(shownVm!.SessionTitle);

        // The session registers while the dialog is up: the title appears without a new dialog.
        titles[Session] = "Server 1";
        coordinator.RefreshSessionTitles();
        Assert.Equal("Server 1", shownVm.SessionTitle);
        Assert.Equal([(string?)null], seenAtShow);

        // A queued prompt reads the title when it is shown, not when it was raised.
        coordinator.Dispatch(new FfiEvent.PromptRaised(Session, 2, new FfiPrompt.Passphrase("b")));
        titles[Session] = "Renamed";
        gate.SetResult();
        await Task.Yield();
        await Task.Yield();
        Assert.Equal([null, "Renamed"], seenAtShow);
    }

    [Fact]
    public async Task Coordinator_cancels_a_dialog_that_was_dismissed_without_an_answer()
    {
        var api = new FakePromptApi();
        var coordinator = new PromptCoordinator(api, _ => Task.CompletedTask);

        coordinator.Dispatch(new FfiEvent.PromptRaised(Session, 5, new FfiPrompt.Passphrase("a")));
        await Task.Yield();

        Assert.IsType<FfiPromptResponse.Declined>(Assert.Single(api.Responses));
        Assert.Equal(0, coordinator.PendingCount);
    }
}
