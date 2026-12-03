#if REDESK_DIAGNOSTICS
using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>
/// Real manager flows (profile load, vault, prompts, trust, state machine, event bus) through the
/// native library, with the scripted loopback connector in place of a protocol.
/// </summary>
public class SessionApiTests
{
    private const string StayConnected = "protocol = \"rdp\"\n";

    /// Secrets are plain method parameters, never fields of an FFI record.
    private static void Answer(PromptApi prompts, ulong session, ulong promptId, string password, bool save = false) =>
        prompts.RespondCredentials(session, promptId, "alice", password, null, save);

    [Fact]
    public async Task Open_prompt_answer_connected_then_close_ends_cancelled()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("loop.example.com");

        var session = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(session);
        var credentials = Assert.IsType<FfiPrompt.Credentials>(raised.Prompt);
        Assert.Equal("alice", credentials.Username);
        Assert.Equal(FfiCredentialsReason.Missing, credentials.Reason);
        Assert.Equal("loop.example.com", credentials.Host); // the prompt names the server it is for
        Assert.NotEqual(0, credentials.Port);
        Assert.Null(rig.Core.PlatformDegraded());

        Answer(rig.Core.Prompts(), session, raised.PromptId, "CANARY-pw");
        var connected = await rig.WaitState<FfiSessionState.Connected>(session);
        Assert.Equal(session, Assert.Single(sessions.List()).Id);
        Assert.NotNull(connected.Size);

        // Input, resize, actions and the grab flag reach the connector without blocking.
        Assert.Equal(FfiInputResult.Queued, sessions.SendInput(session, new FfiInputEvent.FocusLost()));
        Assert.Equal(FfiInputResult.Rejected, sessions.SendInput(session, new FfiInputEvent.Pointer(float.NaN, 0, 0)));
        sessions.Resize(session, 1280, 720, 125);
        sessions.SetGrab(session, true);
        sessions.Action(session, FfiSessionAction.SendCtrlAltDel);
        Assert.Throws<CoreException.InvalidInput>(() => sessions.Resize(session, 0, 720, 100));

        // Input mapping: a scancode the wire has no code for is dropped, not queued.
        Assert.Equal(FfiInputResult.Ignored, sessions.SendInput(session, new FfiInputEvent.Key(0, false, true)));
        Assert.Equal(FfiInputResult.Queued, sessions.SendInput(session, new FfiInputEvent.Key(0x1E, false, true)));

        // View: PrepareView creates the presenter (WARP in test cores); binding a panel needs a real
        // SwapChainPanel on a UI thread, which the app smoke test covers.
        await sessions.PrepareView(session);
        Assert.True(sessions.ViewStats(session)!.Attached);
        Assert.NotNull(sessions.PresenterStats(session));
        Assert.Throws<CoreException.InvalidInput>(() => sessions.BindPanel(session, 0, 1280, 720, 100));
        // Concurrent prepares share one view and never replace it.
        await Task.WhenAll(sessions.PrepareView(session), sessions.PrepareView(session));
        Assert.True(sessions.ViewStats(session)!.Attached);
        sessions.SetFocused(session);
        sessions.ReleaseFocus(session);
        sessions.SetFullscreen(session, false);
        sessions.Detach(session);
        Assert.False(sessions.ViewStats(session)!.Attached);
        Assert.Null(sessions.PresenterStats(session));

        // Typed text is a method parameter (never a record field) and is bounded.
        Assert.Equal(FfiInputResult.Queued, sessions.SendText(session, "CANARY-typed"));
        Assert.Equal(FfiInputResult.Rejected, sessions.SendText(session, new string('a', 5000)));

        var counts = await WaitCounts(rig, c => c.Actions >= 2 && c.Resizes >= 1 && c.Inputs >= 3);
        Assert.Equal(1ul, counts.Attempts);

        sessions.Close(session);
        await rig.WaitFor(e => e is FfiEvent.Cancelled c && c.Session == session ? c : null);
        var final = await rig.WaitState<FfiSessionState.Cancelled>(session);
        Assert.Equal(session, final.Session);
        Assert.Equal(FfiInputResult.SessionGone, sessions.SendInput(session, new FfiInputEvent.FocusLost()));
        Assert.Equal(FfiInputResult.SessionGone, sessions.SendText(session, "late"));

        // Racing the end of a session is normal: enqueue calls are no-ops, not exceptions.
        sessions.Close(session);
        sessions.Resize(session, 800, 600, 100);
        sessions.SetGrab(session, false);
        sessions.Detach(session);
        await Assert.ThrowsAsync<CoreException.NotFound>(() => sessions.PrepareView(session));

        // Close asked the session to disconnect gracefully before it was dropped.
        var closed = await WaitCounts(rig, c => c.Disconnects >= 1);
        Assert.Equal(1ul, closed.Disconnects);
    }

    [Fact]
    public async Task Saved_password_skips_the_prompt_on_the_next_session()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("saved.example.com");

        var first = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(first);
        Answer(rig.Core.Prompts(), first, raised.PromptId, "CANARY-pw", save: true);
        await rig.WaitState<FfiSessionState.Connected>(first);
        sessions.Close(first);
        await rig.WaitFor(e => e is FfiEvent.Cancelled c && c.Session == first ? c : null);

        var second = await sessions.Open(profile);
        await rig.WaitState<FfiSessionState.Connected>(second);
        Assert.Equal(0ul, rig.Core.Prompts().PendingCount());
        Assert.DoesNotContain(rig.AllEvents, e => e is FfiEvent.PromptRaised p && p.Session == second);
        sessions.Close(second);
    }

    [Fact]
    public async Task Prompt_answers_are_validated_and_a_wrong_session_is_rejected()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var prompts = rig.Core.Prompts();
        var profile = await rig.AddProfileAsync("validate.example.com");

        var session = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(session);

        // Answer addressed to another session, wrong answer kind, unknown prompt id.
        Assert.Throws<CoreException.InvalidInput>(() => Answer(prompts, session + 1000, raised.PromptId, "x"));
        Assert.Throws<CoreException.InvalidInput>(() => prompts.RespondPassphrase(session, raised.PromptId, "x"));
        Assert.Throws<CoreException.InvalidInput>(() => prompts.RespondKeyboardInteractive(session, raised.PromptId, ["x"]));
        Assert.Throws<CoreException.InvalidInput>(() => prompts.Respond(session, raised.PromptId, new FfiPromptResponse.Ack()));
        Assert.Throws<CoreException.NotFound>(() => Answer(prompts, session, raised.PromptId + 1000, "x"));
        Assert.Equal(1ul, prompts.PendingCount());

        // The prompt is still answerable, exactly once.
        Answer(prompts, session, raised.PromptId, "pw");
        await rig.WaitState<FfiSessionState.Connected>(session);
        Assert.Throws<CoreException.NotFound>(() => Answer(prompts, session, raised.PromptId, "pw"));
        sessions.Close(session);
    }

    [Fact]
    public async Task Closing_a_session_with_a_pending_prompt_dismisses_the_prompt()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var session = await sessions.Open(await rig.AddProfileAsync("dismiss.example.com"));
        var raised = await rig.WaitPrompt(session);

        sessions.Close(session);
        await rig.WaitFor(e => e is FfiEvent.PromptClosed c && c.PromptId == raised.PromptId ? c : null);
        await rig.WaitFor(e => e is FfiEvent.Cancelled c && c.Session == session ? c : null);
    }

    [Fact]
    public async Task Failed_authentication_ends_with_a_disconnect_reason_that_is_not_retryable()
    {
        using var dir = new TempDir();
        const string script = "protocol = \"rdp\"\n[[attempts]]\nkind = \"fail_auth\"\n";
        await using var rig = await CoreTestRig.StartAsync(dir, script);
        var sessions = rig.Core.Sessions();
        var session = await sessions.Open(await rig.AddProfileAsync("auth.example.com"));
        var raised = await rig.WaitPrompt(session);
        Answer(rig.Core.Prompts(), session, raised.PromptId, "wrong");

        var disconnected = await rig.WaitFor(e => e is FfiEvent.Disconnected d && d.Session == session ? d : null);
        Assert.Equal(FfiDisconnectCode.AuthFailed, disconnected.Reason.Code);
        Assert.False(disconnected.Reason.Retryable);
        Assert.Equal("disconnect.auth_failed", disconnected.Reason.MessageKey);
        var final = await rig.WaitState<FfiSessionState.Disconnected>(session);
        Assert.Equal(FfiDisconnectCode.AuthFailed, ((FfiSessionState.Disconnected)final.State).Reason.Code);
    }

    [Fact]
    public async Task Server_initiated_disconnect_is_reported_with_its_code()
    {
        using var dir = new TempDir();
        const string script =
            "protocol = \"rdp\"\n[[attempts]]\nkind = \"connect\"\nend_after_ms = 150\nend_code = \"server_closed\"\nend_retryable = false\n";
        await using var rig = await CoreTestRig.StartAsync(dir, script);
        var sessions = rig.Core.Sessions();
        var session = await sessions.Open(await rig.AddProfileAsync("drop.example.com"));
        var raised = await rig.WaitPrompt(session);
        Answer(rig.Core.Prompts(), session, raised.PromptId, "pw");

        var disconnected = await rig.WaitFor(e => e is FfiEvent.Disconnected d && d.Session == session ? d : null);
        Assert.Equal(FfiDisconnectCode.ServerClosed, disconnected.Reason.Code);
        Assert.True(SpinWait.SpinUntil(() => sessions.List().Length == 0, TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task Changed_certificate_blocks_until_the_user_explicitly_replaces_it()
    {
        using var dir = new TempDir();
        static string Script(string cert) =>
            $"protocol = \"rdp\"\n[trust]\ncert = \"{cert}\"\nchain_valid = false\nsecurity_rank = 3\nsecurity_label = \"hybrid-ex\"\n";
        await using var rig = await CoreTestRig.StartAsync(dir, Script("server-a"));
        var sessions = rig.Core.Sessions();
        var prompts = rig.Core.Prompts();
        var profile = await rig.AddProfileAsync("trust.example.com");

        // Trust is decided first; the password is asked for only afterwards (lazy credentials).
        var first = await sessions.Open(profile);
        var unknown = await rig.WaitPrompt(first);
        var info = Assert.IsType<FfiPrompt.Trust>(unknown.Prompt).Decision;
        Assert.Equal(FfiTrustKind.Unknown, info.Kind);
        prompts.Respond(first, unknown.PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Accept));
        var creds = await rig.WaitPrompt(first);
        Assert.IsType<FfiPrompt.Credentials>(creds.Prompt);
        Answer(prompts, first, creds.PromptId, "pw", save: true);
        await rig.WaitState<FfiSessionState.Connected>(first);
        sessions.Close(first);
        await rig.WaitFor(e => e is FfiEvent.Cancelled c && c.Session == first ? c : null);

        var endpoint = new FfiTrustEndpoint(FfiProtocol.Rdp, "trust.example.com", 3389);
        var record = await rig.Core.Trust().Lookup(endpoint);
        Assert.NotNull(record?.PinnedFingerprint);

        rig.Core.RegisterTestConnector(Script("server-b"));
        var second = await sessions.Open(profile);
        await rig.WaitFor(e => e is FfiEvent.TrustBlocked b && b.Session == second ? b : null);
        var changed = await rig.WaitPrompt(second);
        var changedInfo = Assert.IsType<FfiPrompt.Trust>(changed.Prompt).Decision;
        Assert.Equal(FfiTrustKind.Changed, changedInfo.Kind);
        Assert.NotEqual(changedInfo.OldFingerprint, changedInfo.Fingerprint);

        // Plain accept must not replace a pin; the prompt stays open for the deliberate answer.
        Assert.Throws<CoreException.InvalidInput>(
            () => prompts.Respond(second, changed.PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Accept)));
        prompts.Respond(second, changed.PromptId, new FfiPromptResponse.Trust(FfiTrustChoice.Replace));
        await rig.WaitState<FfiSessionState.Connected>(second);
        sessions.Close(second);
    }

    [Fact]
    public async Task Parallel_opens_never_lose_the_view_slot_of_a_live_session()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("parallel.example.com");
        var first = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(first);
        Answer(rig.Core.Prompts(), first, raised.PromptId, "pw", save: true);
        await rig.WaitState<FfiSessionState.Connected>(first);

        var all = new List<ulong> { first };
        for (var round = 0; round < 100; round++)
        {
            var ids = await Task.WhenAll(Enumerable.Range(0, 4).Select(_ => sessions.Open(profile)));
            foreach (var id in ids)
            {
                Assert.NotNull(sessions.ViewStats(id));
            }

            all.AddRange(ids);
        }

        // Nothing opened later removed an earlier slot (a lost slot makes Attach/Detach throw).
        Assert.All(all, id => Assert.NotNull(sessions.ViewStats(id)));
        sessions.CloseAll();
    }

    [Fact]
    public async Task Sessions_survive_the_garbage_collection_of_the_core_wrapper()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("gc.example.com");
        var session = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(session);
        Answer(rig.Core.Prompts(), session, raised.PromptId, "pw");
        await rig.WaitState<FfiSessionState.Connected>(session);

        // A ViewModel that keeps only Sessions(); the RedeskCore wrapper is finalized.
        var wrapper = rig.ReleaseCoreWrapper();
        for (var i = 0; i < 10 && wrapper.IsAlive; i++)
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
        }

        Assert.False(wrapper.IsAlive, "the wrapper should have been collected");
        await Task.Delay(300, TestContext.Current.CancellationToken);
        Assert.IsType<FfiSessionState.Connected>(Assert.Single(sessions.List()).State);
        Assert.Equal(FfiInputResult.Queued, sessions.SendInput(session, new FfiInputEvent.FocusLost()));
    }

    [Fact]
    public async Task Shutdown_closes_gracefully_flushes_the_events_and_refuses_new_sessions()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, StayConnected);
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("shutdown.example.com");
        var first = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(first);
        Answer(rig.Core.Prompts(), first, raised.PromptId, "pw", save: true);
        await rig.WaitState<FfiSessionState.Connected>(first);
        var second = await sessions.Open(profile);
        await rig.WaitState<FfiSessionState.Connected>(second);

        Assert.True(await rig.Core.Shutdown(10_000));
        Assert.Empty(sessions.List());
        // Flushed: both terminal events reached the listener before Shutdown returned.
        Assert.Contains(rig.AllEvents, e => e is FfiEvent.Cancelled c && c.Session == first);
        Assert.Contains(rig.AllEvents, e => e is FfiEvent.Cancelled c && c.Session == second);
        Assert.Equal(2ul, rig.Core.TestConnectorCounts(FfiProtocol.Rdp)!.Disconnects);
        await Assert.ThrowsAsync<CoreException.Cancelled>(() => sessions.Open(profile));
    }

    private static async Task<FfiLoopbackCounts> WaitCounts(CoreTestRig rig, Func<FfiLoopbackCounts, bool> ready)
    {
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(10);
        while (DateTime.UtcNow < deadline)
        {
            var counts = rig.Core.TestConnectorCounts(FfiProtocol.Rdp);
            if (counts is not null && ready(counts))
            {
                return counts;
            }

            await Task.Delay(20);
        }

        throw new TimeoutException("loopback connector did not see the expected calls");
    }
}
#endif
