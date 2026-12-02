using Redesk.App.Services;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.App.Tests;

public class SessionViewModelTests
{
    private const ulong Id = 11;

    private static SessionViewModel Create(FakeSessionApi api, ulong id = Id) => new(id, "profile-1", "Server 1", api);

    private static FfiEvent.StateChanged State(FfiSessionState state, ulong id = Id, FfiServerText? title = null, FfiSize? size = null) =>
        new FfiEvent.StateChanged(id, state, title, size);

    private static FfiDisconnectReason Reason(FfiDisconnectCode code = FfiDisconnectCode.ServerClosed, bool retryable = true, string? serverText = null) =>
        new(code, retryable, serverText is null ? null : new FfiServerText(serverText, "Message from server: " + serverText, "label.server"), "disconnect.server_closed");

    private static SessionViewModel Connected(FakeSessionApi api)
    {
        var vm = Create(api);
        vm.Handle(State(new FfiSessionState.Connected()));
        return vm;
    }

    // ---- state tracking ----------------------------------------------------------------------

    [Fact]
    public void Starts_connecting_with_an_overlay_and_no_input()
    {
        var vm = Create(new FakeSessionApi());

        Assert.Equal(SessionPhase.Connecting, vm.Phase);
        Assert.Equal(SessionOverlay.Connecting, vm.Overlay);
        Assert.False(vm.AcceptsInput);
    }

    [Theory]
    [InlineData(typeof(FfiSessionState.Connecting))]
    [InlineData(typeof(FfiSessionState.TrustCheck))]
    [InlineData(typeof(FfiSessionState.Authenticating))]
    [InlineData(typeof(FfiSessionState.OpeningTunnel))]
    [InlineData(typeof(FfiSessionState.Idle))]
    public void Pre_connected_states_show_the_connecting_overlay(Type stateType)
    {
        var vm = Connected(new FakeSessionApi());
        var state = (FfiSessionState)Activator.CreateInstance(stateType)!;

        vm.Handle(State(state));

        Assert.Equal(SessionOverlay.Connecting, vm.Overlay);
    }

    [Fact]
    public void Connected_clears_the_overlay_and_accepts_input_and_records_title_and_size()
    {
        var vm = Create(new FakeSessionApi());

        vm.Handle(State(new FfiSessionState.Connected(), title: new FfiServerText("Desktop", "Message from server: Desktop", "k"), size: new FfiSize(1920, 1080)));

        Assert.Equal(SessionOverlay.None, vm.Overlay);
        Assert.True(vm.AcceptsInput);
        Assert.Equal("Server 1", vm.Title); // server title never replaces the app's tab title
        Assert.Equal("Message from server: Desktop", vm.ServerTitleLabeled);
        Assert.Equal(new FfiSize(1920, 1080), vm.RemoteSize);
    }

    [Fact]
    public void Reconnecting_event_exposes_attempt_and_delay()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(new FfiEvent.Reconnecting(Id, 2, 5, 4000));

        Assert.Equal(SessionOverlay.Reconnecting, vm.Overlay);
        Assert.Equal((2u, 5u, 4000UL), (vm.ReconnectAttempt, vm.ReconnectMaxAttempts, vm.ReconnectDelayMs));
        Assert.False(vm.AcceptsInput);
    }

    [Fact]
    public void Reconnecting_state_snapshot_is_handled_too()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(State(new FfiSessionState.Reconnecting(1, 1500)));

        Assert.Equal(SessionPhase.Reconnecting, vm.Phase);
        Assert.Equal(1500UL, vm.ReconnectDelayMs);
    }

    [Fact]
    public void Disconnected_shows_message_and_labeled_server_text_and_is_sticky()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(new FfiEvent.Disconnected(Id, Reason(retryable: true, serverText: "Logged off by admin")));
        vm.Handle(State(new FfiSessionState.Connected())); // late snapshot must not undo it

        Assert.Equal(SessionPhase.Disconnected, vm.Phase);
        Assert.Equal(SessionOverlay.Disconnected, vm.Overlay);
        Assert.Equal("The remote computer closed the connection.", vm.DisconnectMessage);
        Assert.Equal("Message from server: Logged off by admin", vm.ServerMessage);
        Assert.True(vm.CanReconnect);
    }

    [Fact]
    public void Non_retryable_disconnect_cannot_reconnect()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(new FfiEvent.Disconnected(Id, Reason(FfiDisconnectCode.AuthFailed, retryable: false)));

        Assert.False(vm.CanReconnect);
        Assert.False(vm.ReconnectCommand.CanExecute(null));
        Assert.Null(vm.ServerMessage);
    }

    [Fact]
    public void Cancelled_closes_the_session_view()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(new FfiEvent.Cancelled(Id));

        Assert.Equal(SessionPhase.Closed, vm.Phase);
        Assert.Equal(SessionOverlay.Disconnected, vm.Overlay);
        Assert.False(vm.CanReconnect);
    }

    [Fact]
    public void Events_of_other_sessions_are_ignored()
    {
        var vm = Create(new FakeSessionApi());

        vm.Handle(State(new FfiSessionState.Connected(), id: Id + 1));
        vm.Handle(new FfiEvent.Disconnected(Id + 1, Reason()));
        vm.Handle(new FfiEvent.Cancelled(Id + 1));

        Assert.Equal(SessionPhase.Connecting, vm.Phase);
    }

    // ---- input -------------------------------------------------------------------------------

    [Fact]
    public void Input_is_forwarded_only_while_connected()
    {
        var api = new FakeSessionApi();
        var vm = Create(api);

        Assert.Equal(FfiInputResult.SessionGone, vm.SendKey(0x1E, extended: false, down: true));
        Assert.Equal(FfiInputResult.SessionGone, vm.SendText("a"));
        Assert.Empty(api.Inputs);
        Assert.Empty(api.Texts);

        vm.Handle(State(new FfiSessionState.Connected()));
        Assert.Equal(FfiInputResult.Queued, vm.SendKey(0x1E, extended: false, down: true));
        vm.SendKey(0x4D, extended: true, down: false);
        vm.SendPointer(10.5f, 20f, PointerButtons.Left | PointerButtons.Right);
        vm.SendWheel(0, 120);
        vm.SendText("ä");

        Assert.Equal(
            [
                new FfiInputEvent.Key(0x1E, false, true),
                new FfiInputEvent.Key(0x4D, true, false),
                new FfiInputEvent.Pointer(10.5f, 20f, 3),
                new FfiInputEvent.Wheel(0, 120),
            ],
            api.Inputs);
        Assert.Equal(["ä"], api.Texts);

        vm.Handle(new FfiEvent.Disconnected(Id, Reason()));
        Assert.Equal(FfiInputResult.SessionGone, vm.SendKey(0x1E, false, true));
        Assert.Equal(4, api.Inputs.Count);
    }

    [Fact]
    public void Non_finite_pointer_is_rejected_before_the_core()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        Assert.Equal(FfiInputResult.Rejected, vm.SendPointer(float.NaN, 1, PointerButtons.None));
        Assert.Equal(FfiInputResult.Rejected, vm.SendPointer(1, float.PositiveInfinity, PointerButtons.None));
        Assert.Empty(api.Inputs);
    }

    [Fact]
    public void Focus_lost_is_forwarded_while_connecting_but_not_after_close()
    {
        var api = new FakeSessionApi();
        var vm = Create(api);

        vm.NotifyFocusLost();
        Assert.IsType<FfiInputEvent.FocusLost>(Assert.Single(api.Inputs));

        vm.Close();
        vm.NotifyFocusLost();
        Assert.Single(api.Inputs);
    }

    // ---- commands ----------------------------------------------------------------------------

    [Fact]
    public void Ctrl_alt_del_needs_a_connected_session()
    {
        var api = new FakeSessionApi();
        var vm = Create(api);
        Assert.False(vm.SendCtrlAltDelCommand.CanExecute(null));

        vm.Handle(State(new FfiSessionState.Connected()));
        Assert.True(vm.SendCtrlAltDelCommand.CanExecute(null));
        vm.SendCtrlAltDelCommand.Execute(null);

        Assert.Equal([$"action {Id} SendCtrlAltDel"], api.Calls);
    }

    [Fact]
    public void Toggle_grab_flips_the_flag_and_reverts_on_failure()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        vm.ToggleGrabCommand.Execute(null);
        Assert.True(vm.IsGrabbed);
        vm.ToggleGrabCommand.Execute(null);
        Assert.False(vm.IsGrabbed);
        Assert.Equal([$"grab {Id} True", $"grab {Id} False"], api.Calls);

        api.SetGrabError = new CoreException.Internal("error.internal", "boom");
        vm.ToggleGrabCommand.Execute(null);
        Assert.False(vm.IsGrabbed);
        Assert.Equal("An internal error occurred.", vm.ErrorMessage);
    }

    [Fact]
    public void Disconnect_releases_the_grab_natively_and_stops_forwarding_keys()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.ToggleGrabCommand.Execute(null);
        api.Calls.Clear();

        vm.Handle(new FfiEvent.Disconnected(Id, Reason()));

        Assert.False(vm.IsGrabbed);
        // The native side is told too (the Rust core also drops it on the terminal event).
        Assert.Equal([$"grab {Id} False", $"release-focus {Id}"], api.Calls);
        Assert.Equal(FfiInputResult.SessionGone, vm.SendKey(0x1E, false, true));
        Assert.Empty(api.Inputs);
    }

    [Fact]
    public void Cancel_releases_the_grab_natively()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.ToggleGrabCommand.Execute(null);
        api.Calls.Clear();

        vm.Handle(new FfiEvent.Cancelled(Id));

        Assert.False(vm.IsGrabbed);
        Assert.Equal([$"grab {Id} False", $"release-focus {Id}"], api.Calls);
    }

    [Fact]
    public void Reconnecting_clears_the_grab_toggle_and_keeps_keys_away()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.ToggleGrabCommand.Execute(null);

        vm.Handle(new FfiEvent.Reconnecting(Id, 1, 3, 1000));

        Assert.False(vm.IsGrabbed);
        Assert.Equal(FfiInputResult.SessionGone, vm.SendKey(0x1E, false, true));
        Assert.Empty(api.Inputs);
    }

    [Fact]
    public void Window_deactivation_releases_keys_and_native_focus_and_activation_restores_it()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.NotifyFocusGained();
        api.Calls.Clear();

        vm.NotifyWindowDeactivated();

        Assert.IsType<FfiInputEvent.FocusLost>(Assert.Single(api.Inputs));
        Assert.Equal(["focus "], api.Calls);

        api.Calls.Clear();
        vm.NotifyWindowActivated();
        Assert.Equal([$"focus {Id}"], api.Calls);
    }

    [Fact]
    public void Window_deactivation_still_releases_keys_while_reconnecting()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.Handle(new FfiEvent.Reconnecting(Id, 1, 3, 1000));

        vm.NotifyWindowDeactivated();

        Assert.IsType<FfiInputEvent.FocusLost>(Assert.Single(api.Inputs));
    }

    [Fact]
    public void Focus_calls_survive_a_native_failure()
    {
        var api = new FakeSessionApi { FocusError = new InternalException("boom") };
        var vm = Connected(api);

        vm.NotifyFocusGained();
        vm.NotifyFocusLost();
        vm.NotifyWindowDeactivated();
    }

    [Fact]
    public void Close_detaches_closes_once_and_raises_closed_once()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        _ = vm.AttachAsync(1234, 800, 600, 100);
        var closed = 0;
        vm.Closed += (_, _) => closed++;

        vm.CloseCommand.Execute(null);
        vm.CloseCommand.Execute(null);

        Assert.Equal(1, closed);
        Assert.Equal(SessionPhase.Closed, vm.Phase);
        Assert.Equal([$"attach {Id} 1234 800x600@100", $"detach {Id}", $"close {Id}"], api.Calls);
    }

    // ---- view attach -------------------------------------------------------------------------

    [Fact]
    public async Task Attach_clamps_geometry_and_resize_follows()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        await vm.AttachAsync(42, 0, 99999, 10);
        Assert.True(vm.IsAttached);
        vm.Resize(1280, 720, 125);

        Assert.Equal([$"attach {Id} 42 1x16384@50", $"resize {Id} 1280x720@125"], api.Calls);
    }

    [Fact]
    public async Task Resize_before_attach_is_remembered_and_not_sent()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        vm.Resize(640, 480, 100);

        Assert.Empty(api.Calls);
        await vm.AttachAsync(1, 640, 480, 100);
        Assert.Single(api.Calls);
    }

    [Fact]
    public async Task Resize_during_attach_is_applied_after_it_completes()
    {
        var api = new FakeSessionApi { AttachGate = new TaskCompletionSource() };
        var vm = Connected(api);

        var attach = vm.AttachAsync(1, 800, 600, 100);
        vm.Resize(1024, 768, 150);
        Assert.False(vm.IsAttached);
        api.AttachGate.SetResult();
        await attach;

        Assert.True(vm.IsAttached);
        Assert.Equal([$"attach {Id} 1 1024x768@150"], api.Calls);
    }

    [Fact]
    public async Task Detach_during_attach_drops_the_late_binding()
    {
        var api = new FakeSessionApi { AttachGate = new TaskCompletionSource() };
        var vm = Connected(api);

        var attach = vm.AttachAsync(1, 800, 600, 100);
        vm.Detach();
        api.AttachGate.SetResult();
        await attach;

        Assert.False(vm.IsAttached);
        // The early detach releases the view being prepared; the late result is dropped (no bind).
        Assert.Equal([$"detach {Id}", $"detach {Id}"], api.Calls);
    }

    [Fact]
    public async Task Late_result_of_a_cancelled_attach_does_not_unbind_a_newer_attach()
    {
        var api = new FakeSessionApi { AttachGate = new TaskCompletionSource() };
        var vm = Connected(api);
        var first = vm.AttachAsync(1, 800, 600, 100);
        vm.Detach();
        api.Calls.Clear();

        var second = vm.AttachAsync(1, 800, 600, 100); // also waits on the gate
        api.AttachGate.SetResult();
        await first;
        await second;

        Assert.True(vm.IsAttached);
        Assert.DoesNotContain($"detach {Id}", api.Calls);
    }

    [Fact]
    public async Task Second_attach_while_attached_is_ignored_and_detach_is_idempotent()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        await vm.AttachAsync(1, 800, 600, 100);
        await vm.AttachAsync(1, 800, 600, 100);
        vm.Detach();
        vm.Detach();

        Assert.Equal([$"attach {Id} 1 800x600@100", $"detach {Id}"], api.Calls);
    }

    [Fact]
    public async Task Attach_to_a_stale_session_reports_once_and_is_not_retried()
    {
        var api = new FakeSessionApi { AttachError = new CoreException.NotFound("error.not_found", "session") };
        var vm = Connected(api);

        await vm.AttachAsync(1, 800, 600, 100);
        await vm.AttachAsync(1, 810, 600, 100);

        Assert.False(vm.IsAttached);
        Assert.Equal("The item no longer exists.", vm.ErrorMessage);
        Assert.Equal(1, api.PrepareCount);
    }

    [Fact]
    public async Task Attach_is_skipped_for_an_ended_session()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.Handle(new FfiEvent.Disconnected(Id, Reason()));

        await vm.AttachAsync(1, 800, 600, 100);

        Assert.Empty(api.Calls);
    }

    // ---- manual reconnect --------------------------------------------------------------------

    [Fact]
    public async Task Reconnect_opens_the_profile_again_and_reattaches_the_view_to_the_new_session()
    {
        var api = new FakeSessionApi { NextOpenId = 200 };
        var vm = Connected(api);
        await vm.AttachAsync(77, 800, 600, 100);
        vm.Handle(new FfiEvent.Disconnected(Id, Reason(retryable: true)));
        var changed = new List<ulong>();
        vm.SessionIdChanged += (_, old) => changed.Add(old);
        api.Calls.Clear();

        Assert.True(vm.ReconnectCommand.CanExecute(null));
        vm.ReconnectCommand.Execute(null);
        await Task.Delay(50, TestContext.Current.CancellationToken); // async command: let it finish

        Assert.Equal(200UL, vm.SessionId);
        Assert.Equal([Id], changed);
        Assert.Equal(SessionPhase.Connecting, vm.Phase);
        Assert.Equal(string.Empty, vm.DisconnectMessage);
        Assert.Equal(["open profile-1 -> 200", $"detach {Id}", "attach 200 77 800x600@100"], api.Calls);
        Assert.True(vm.IsAttached);
        Assert.False(vm.CanReconnect);
    }

    [Fact]
    public async Task Reconnect_failure_is_reported_and_keeps_the_disconnected_state()
    {
        var api = new FakeSessionApi { OpenError = new CoreException.Unsupported("error.unsupported", "no connector") };
        var vm = Connected(api);
        vm.Handle(new FfiEvent.Disconnected(Id, Reason(retryable: true)));

        vm.ReconnectCommand.Execute(null);
        await Task.Delay(50, TestContext.Current.CancellationToken);

        Assert.Equal(Id, vm.SessionId);
        Assert.Equal(SessionPhase.Disconnected, vm.Phase);
        Assert.Equal("This is not supported yet.", vm.ErrorMessage);
    }

    // ---- registry ----------------------------------------------------------------------------

    [Fact]
    public async Task Registry_routes_by_id_and_replays_events_that_beat_the_open_result()
    {
        var api = new FakeSessionApi { NextOpenId = 300 };
        var registry = new SessionRegistry(api);
        registry.Dispatch(State(new FfiSessionState.Connected(), id: 300)); // arrives before Open returns

        var vm = await registry.OpenAsync("p", "Tab");

        Assert.Equal(SessionPhase.Connected, vm.Phase);
        registry.Dispatch(new FfiEvent.Disconnected(300, Reason()));
        Assert.Equal(SessionPhase.Disconnected, vm.Phase);
    }

    [Fact]
    public async Task Registry_forgets_closed_sessions_and_does_not_buffer_for_them()
    {
        var api = new FakeSessionApi { NextOpenId = 400 };
        var registry = new SessionRegistry(api);
        var vm = await registry.OpenAsync("p", "Tab");

        vm.Close();
        registry.Dispatch(new FfiEvent.Cancelled(400));

        Assert.Empty(registry.Sessions);
        Assert.Null(registry.TitleOf(400));
    }

    [Fact]
    public async Task Registry_follows_a_reconnected_session_to_its_new_id()
    {
        var api = new FakeSessionApi { NextOpenId = 500 };
        var registry = new SessionRegistry(api);
        var vm = await registry.OpenAsync("p", "Tab");
        registry.Dispatch(new FfiEvent.Disconnected(500, Reason(retryable: true)));
        registry.Dispatch(State(new FfiSessionState.Connected(), id: 501)); // beats the reconnect

        vm.ReconnectCommand.Execute(null);
        await Task.Delay(50, TestContext.Current.CancellationToken);

        Assert.Equal(501UL, vm.SessionId);
        Assert.Equal(SessionPhase.Connected, vm.Phase);
        registry.Dispatch(new FfiEvent.Disconnected(501, Reason()));
        Assert.Equal(SessionPhase.Disconnected, vm.Phase);
    }

    // ---- quick connect -----------------------------------------------------------------------

    [Theory]
    [InlineData("", 3389, false)]
    [InlineData("host name", 3389, false)]
    [InlineData("host", 0, false)]
    [InlineData("host", 65536, false)]
    [InlineData("host", 3389, true)]
    [InlineData("10.0.0.1", 22, true)]
    public void Quick_connect_validates_host_and_port(string host, int port, bool valid) =>
        Assert.Equal(valid, QuickConnectService.Validate(new QuickConnectRequest(FfiProtocol.Rdp, host, port, "u")) is null);

    [Fact]
    public void Quick_connect_profile_name_is_stable_so_profiles_are_reused()
    {
        var request = new QuickConnectRequest(FfiProtocol.Ssh, " host ", 22, " me ");

        Assert.Equal("[dev] SSH me@host:22", QuickConnectService.ProfileName(request));
    }

    // ---- focus, grab release, render health, panel lifetime ------------------------------------

    [Fact]
    public void Focus_gain_claims_the_session_and_focus_loss_only_releases_it()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);

        vm.NotifyFocusGained();
        vm.NotifyFocusLost();

        Assert.Equal([$"focus {Id}", $"release-focus {Id}"], api.Calls);
        Assert.Contains(api.Inputs, e => e is FfiInputEvent.FocusLost);
    }

    [Fact]
    public void Release_hotkey_event_turns_the_grab_toggle_off_without_calling_back()
    {
        var api = new FakeSessionApi();
        var vm = Connected(api);
        vm.ToggleGrabCommand.Execute(null);
        api.Calls.Clear();

        vm.Handle(new FfiEvent.GrabReleased(Id));
        vm.Handle(new FfiEvent.GrabReleased(Id + 1)); // another session: ignored

        Assert.False(vm.IsGrabbed);
        Assert.Empty(api.Calls);
    }

    [Fact]
    public void A_failed_presenter_is_reported_and_cleared_when_it_recovers()
    {
        var vm = Connected(new FakeSessionApi());

        vm.Handle(new FfiEvent.ViewStatusChanged(Id, new FfiViewStatus.Failed("render thread died")));
        Assert.NotNull(vm.RenderError);
        Assert.Equal(SessionPhase.Connected, vm.Phase); // the session itself keeps running

        vm.Handle(new FfiEvent.ViewStatusChanged(Id, new FfiViewStatus.Running()));
        Assert.Null(vm.RenderError);
    }

    [Fact]
    public async Task A_panel_that_unloaded_while_preparing_is_never_bound()
    {
        var api = new FakeSessionApi { AttachGate = new TaskCompletionSource() };
        var vm = Connected(api);
        var panel = 4242UL;

        var attach = vm.AttachAsync(() => panel, 800, 600, 100);
        panel = 0; // the view unloaded: its pointer provider now answers 0
        api.AttachGate.SetResult();
        await attach;

        Assert.False(vm.IsAttached);
        Assert.Equal([$"detach {Id}"], api.Calls);
    }

    [Fact]
    public async Task A_rejected_bind_releases_the_prepared_view_and_is_not_retried()
    {
        var api = new FakeSessionApi { BindError = new CoreException.InvalidInput("error.invalid_input", "panel", "not a SwapChainPanel pointer") };
        var vm = Connected(api);

        await vm.AttachAsync(7, 800, 600, 100);
        await vm.AttachAsync(7, 810, 600, 100);

        Assert.False(vm.IsAttached);
        Assert.NotNull(vm.ErrorMessage);
        Assert.Equal([$"detach {Id}"], api.Calls);
    }
}
